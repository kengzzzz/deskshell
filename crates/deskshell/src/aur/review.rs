//! Stand-in for `deskshell_pacman::review`, until it is merged. The store is only in memory.

use std::collections::BTreeMap;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use deskshell_pacman::Config;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Digest(String);

impl Digest {
    fn of(value: &impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        Self(format!("{:064x}", hasher.finish()))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Digest {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        if text.len() == 64 && text.bytes().all(hex) {
            Ok(Self(text.to_owned()))
        } else {
            Err(String::from("no SHA-256 digest"))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct File {
    pub exec: bool,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Files(BTreeMap<String, File>);

impl Files {
    pub fn new(files: impl IntoIterator<Item = (String, File)>) -> Self {
        Self(files.into_iter().collect())
    }

    pub fn digest(&self) -> Digest {
        Digest::of(self)
    }

    pub fn get(&self, name: &str) -> Option<&File> {
        self.0.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &File)> {
        self.0
            .iter()
            .map(|(name, file)| (name.as_str(), file))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SrcInfo {
    pub base: String,
    pub version: String,
    pub packages: Vec<SrcPackage>,
    pub make_depends: Vec<String>,
    pub check_depends: Vec<String>,
    pub sources: Vec<String>,
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SrcPackage {
    pub name: String,
    pub install: Option<String>,
    pub depends: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub base: String,
    pub digest: Digest,
    pub version: String,
    pub packages: Vec<String>,
    pub maintainer: Option<String>,
    pub last_modified: i64,
    pub time: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub digest: Digest,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ready {
    pub stamp: String,
    pub bases: Vec<ReadyBase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReadyBase {
    pub base: String,
    pub digest: Digest,
    pub packages: Vec<ReadyPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReadyPackage {
    pub name: String,
    pub old: String,
    pub version: String,
    pub file: PathBuf,
    pub sha256: Digest,
}

impl Ready {
    pub fn id(&self) -> Digest {
        Digest::of(self)
    }

    pub fn packages(&self) -> impl Iterator<Item = &ReadyPackage> {
        self.bases
            .iter()
            .flat_map(|base| &base.packages)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub base: String,
    pub packages: Vec<Member>,
    pub version: String,
    pub maintainer: Option<String>,
    pub last_modified: i64,
    pub url_path: String,
    pub stand: Stand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub installed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stand {
    ToReview,
    Approved,
    Failed,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub waiting: Waiting,
    pub files: Files,
    pub digest: Digest,
    pub srcinfo: SrcInfo,
    pub changes: Vec<FileChange>,
    pub labels: Vec<Label>,
    pub needs: Needs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Unreachable(String),
    Refused(String),
    NotPublished,
}

/// `binary` is set for a file that is no text. It has only a note and blocks the approval.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileChange {
    pub name: String,
    pub added: usize,
    pub removed: usize,
    pub rows: Vec<Row>,
    pub binary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Same(String),
    Added(String),
    Removed(String),
    Note(String),
    Folded { lines: usize, text: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    VersionOnly,
    InstallScript,
    NewAddress,
    ChecksumOff,
    NewMaintainer,
    Age(u32),
    NeverReviewed,
    Large(usize),
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VersionOnly => f.write_str("Version and checksums only"),
            Self::InstallScript => f.write_str("Install script changed"),
            Self::NewAddress => f.write_str("New download address"),
            Self::ChecksumOff => f.write_str("Checksum turned off"),
            Self::NewMaintainer => f.write_str("New maintainer"),
            Self::Age(1) => f.write_str("1 hour old"),
            Self::Age(hours) => write!(f, "{hours} hours old"),
            Self::NeverReviewed => f.write_str("Never reviewed"),
            Self::Large(lines) => write!(f, "Large change, {lines} lines"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub name: String,
    pub packages: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    pub tools: Vec<Tool>,
    pub choices: Vec<Choice>,
    pub aur_only: Vec<String>,
    pub waits_for: Vec<String>,
    pub keys: Vec<String>,
    pub unknown: Option<String>,
}

impl Needs {
    pub fn blocks(&self) -> bool {
        !(self.choices.is_empty()
            && self.aur_only.is_empty()
            && self.waits_for.is_empty()
            && self.keys.is_empty()
            && self.unknown.is_none())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    Plain(&'a str),
    Marked(&'a str),
    Code(char),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Plain,
    Marked,
    Code,
}

/// Takes a whole line, because the white space at its end is marked.
pub fn parts(line: &str) -> impl Iterator<Item = Part<'_>> {
    let end = line.trim_end_matches([' ', '\t']).len();
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &line[at..];
        let first = rest.chars().next()?;
        if at == end {
            at = line.len();
            return Some(Part::Marked(rest));
        }
        let kind = class(first);
        if kind == Class::Code {
            at += first.len_utf8();
            return Some(Part::Code(first));
        }
        let text = &line[at..end];
        let text = &text[..text
            .find(|character| class(character) != kind)
            .unwrap_or(text.len())];
        at += text.len();
        Some(if kind == Class::Plain { Part::Plain(text) } else { Part::Marked(text) })
    })
}

fn class(character: char) -> Class {
    if matches!(character, ' '..='~' | '\t') {
        Class::Plain
    } else if character.is_control() || character.is_whitespace() || hidden(character) {
        Class::Code
    } else {
        Class::Marked
    }
}

/// Unicode's default ignorable and format characters, blank letters, and the blocks of the
/// scripts that are written from right to left.
fn hidden(character: char) -> bool {
    matches!(character,
        '\u{ad}'
        | '\u{34f}'
        | '\u{590}'..='\u{8ff}'
        | '\u{115f}'..='\u{1160}'
        | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{2800}'
        | '\u{3164}'
        | '\u{fb1d}'..='\u{fdff}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{fe70}'..='\u{feff}'
        | '\u{ffa0}'
        | '\u{fff0}'..='\u{fffb}'
        | '\u{10800}'..='\u{10fff}'
        | '\u{13430}'..='\u{1345f}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{1e800}'..='\u{1efff}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// Asks the AUR again. Blocking, for a worker thread.
pub fn load(_config: &Config, _waiting: &Waiting) -> Result<Loaded, Problem> {
    Err(Problem::Unreachable(String::from(
        "not connected",
    )))
}

/// What the last check found.
pub fn waiting(_report: &deskshell_pacman::Report) -> Vec<Waiting> {
    Vec::new()
}

/// What an approved base needs, from its stored files. It asks no server. Blocking.
pub fn needs(_config: &Config, store: &Store, approval: &Approval) -> Needs {
    store
        .lock()
        .needs
        .get(&approval.base)
        .cloned()
        .unwrap_or_default()
}

/// Where a base stands by the disk and the last check. None when nothing is left to do.
pub fn stand(store: &Store, waiting: &Waiting) -> Option<Stand> {
    let Some(approval) = store.approval(&waiting.base) else {
        return Some(Stand::ToReview);
    };
    if store.installed(&waiting.base).as_ref() == Some(&approval.digest) {
        return (waiting.last_modified > approval.last_modified).then_some(Stand::ToReview);
    }
    if waiting.last_modified > approval.last_modified {
        return Some(Stand::ToReview);
    }
    let failed = |failure: Failure| failure.digest == approval.digest;
    if store
        .failed(&waiting.base)
        .is_some_and(failed)
    {
        return Some(Stand::Failed);
    }
    let ready = store.ready().is_some_and(|ready| {
        ready
            .bases
            .iter()
            .any(|base| base.base == waiting.base && base.digest == approval.digest)
    });
    Some(if ready { Stand::Ready } else { Stand::Approved })
}

#[derive(Debug, Default)]
struct Disk {
    approvals: BTreeMap<String, (Approval, Files)>,
    installed: BTreeMap<String, Digest>,
    failed: BTreeMap<String, Failure>,
    ready: Option<Ready>,
    needs: BTreeMap<String, Needs>,
}

#[derive(Debug, Default)]
pub struct Store(Mutex<Disk>);

impl Store {
    pub fn new(_root: PathBuf) -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Disk> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn approval(&self, base: &str) -> Option<Approval> {
        self.lock()
            .approvals
            .get(base)
            .map(|(approval, _)| approval.clone())
    }

    pub fn files(&self, base: &str, digest: &Digest) -> io::Result<Files> {
        self.lock()
            .approvals
            .get(base)
            .filter(|(approval, _)| approval.digest == *digest)
            .map(|(_, files)| files.clone())
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    pub fn approve(&self, approval: &Approval, files: &Files) -> io::Result<()> {
        self.lock().approvals.insert(
            approval.base.clone(),
            (approval.clone(), files.clone()),
        );
        Ok(())
    }

    pub fn take_back(&self, base: &str) -> io::Result<()> {
        self.lock().approvals.remove(base);
        Ok(())
    }

    pub fn installed(&self, base: &str) -> Option<Digest> {
        self.lock().installed.get(base).cloned()
    }

    pub fn set_installed(&self, base: &str, digest: &Digest) -> io::Result<()> {
        self.lock()
            .installed
            .insert(base.to_owned(), digest.clone());
        Ok(())
    }

    pub fn failed(&self, base: &str) -> Option<Failure> {
        self.lock().failed.get(base).cloned()
    }

    pub fn set_failed(&self, base: &str, failure: &Failure) -> io::Result<()> {
        self.lock()
            .failed
            .insert(base.to_owned(), failure.clone());
        Ok(())
    }

    pub fn clear_failed(&self, base: &str) -> io::Result<()> {
        self.lock().failed.remove(base);
        Ok(())
    }

    pub fn ready(&self) -> Option<Ready> {
        self.lock().ready.clone()
    }

    pub fn write_ready(&self, ready: &Ready) -> io::Result<()> {
        self.lock().ready = Some(ready.clone());
        Ok(())
    }

    pub fn drop_ready(&self) -> io::Result<()> {
        self.lock().ready = None;
        Ok(())
    }

    /// Only this stand-in has it, for tests.
    pub fn set_needs(&self, base: &str, needs: Needs) {
        self.lock()
            .needs
            .insert(base.to_owned(), needs);
    }
}
