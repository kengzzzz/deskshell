//! Facts about a change that are easy to miss. None of them says that a package is safe.

use std::fmt;

use super::diff::{FileChange, PKGBUILD, Row};
use super::files::Files;
use super::srcinfo::{self, SrcInfo, is_sums};
use super::store::Approval;

/// More changed lines than this make a large change.
const LARGE: usize = 1000;
const NEW_HOURS: i64 = 72;

/// Display is the text for the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    VersionOnly,
    InstallScript,
    NewAddress,
    ChecksumOff,
    NewMaintainer,
    /// Hours since the files changed on the AUR.
    Age(u32),
    NeverReviewed,
    /// Changed lines.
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
            Self::Age(0) => f.write_str("Less than 1 hour old"),
            Self::Age(1) => f.write_str("1 hour old"),
            Self::Age(hours) => write!(f, "{hours} hours old"),
            Self::NeverReviewed => f.write_str("Never reviewed"),
            Self::Large(lines) => {
                let lines = lines.to_string();
                f.write_str("Large change, ")?;
                for (at, digit) in lines.char_indices() {
                    if at > 0 && (lines.len() - at).is_multiple_of(3) {
                        f.write_str(",")?;
                    }
                    write!(f, "{digit}")?;
                }
                f.write_str(" lines")
            }
        }
    }
}

/// What was approved before, to compare with.
pub struct Before<'a> {
    pub approval: &'a Approval,
    pub files: &'a Files,
    pub srcinfo: SrcInfo,
}

/// The ones to look at first stand first, because the list of packages shows only one.
/// `modified` and `now` are Unix times.
pub fn labels(
    before: Option<&Before<'_>>,
    files: &Files,
    srcinfo: &SrcInfo,
    changes: &[FileChange],
    maintainer: Option<&str>,
    modified: i64,
    now: i64,
) -> Vec<Label> {
    let mut labels = Vec::new();
    let mut add = |label, when| {
        if when {
            labels.push(label);
        }
    };
    add(Label::NeverReviewed, before.is_none());
    add(
        Label::InstallScript,
        changes.iter().any(|change| {
            is_script(&change.name, srcinfo)
                || before.is_some_and(|before| is_script(&change.name, &before.srcinfo))
        }),
    );
    if let Some(before) = before {
        let old = &before.srcinfo;
        add(Label::NewAddress, new_address(old, srcinfo));
        add(Label::ChecksumOff, checksum_off(old, srcinfo));
        add(
            Label::NewMaintainer,
            before.approval.maintainer.as_deref() != maintainer,
        );
    }
    let lines = changes
        .iter()
        .map(|change| change.added + change.removed)
        .sum();
    add(Label::Large(lines), lines > LARGE);
    if let Some(before) = before {
        add(
            Label::VersionOnly,
            version_only(before, files, srcinfo, changes),
        );
    }
    let hours = (now - modified).max(0) / 3600;
    add(Label::Age(hours as u32), hours < NEW_HOURS);
    labels
}

/// Whether pacman runs this file as root, by its ending or because `.SRCINFO` names it.
pub fn is_script(name: &str, srcinfo: &SrcInfo) -> bool {
    name.ends_with(".install")
        || name.ends_with(".hook")
        || srcinfo
            .packages
            .iter()
            .any(|package| package.install.as_deref() == Some(name))
}

/// `text` with the version `from` as a word replaced by `to`. A `v` in front may belong to it.
fn moved(text: &str, from: &str, to: &str) -> String {
    let word = |character: char| character.is_ascii_alphanumeric();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, _) in text.match_indices(from) {
        let before = &text[..start];
        let before = before
            .strip_suffix('v')
            .unwrap_or(before);
        if !before.ends_with(word) && !text[start + from.len()..].starts_with(word) {
            out.push_str(&text[at..start]);
            out.push_str(to);
            at = start + from.len();
        }
    }
    out.push_str(&text[at..]);
    out
}

/// The host and the first two parts of the path. `None` for a file in the package itself.
fn address(source: &str) -> Option<(String, Vec<&str>)> {
    let url = source
        .split_once("::")
        .map_or(source, |(_, url)| url);
    let Some((_, rest)) = url.split_once("://") else {
        return url
            .contains(':')
            .then(|| (url.to_owned(), Vec::new()));
    };
    let rest = &rest[..rest
        .find(['?', '#'])
        .unwrap_or(rest.len())];
    let mut parts = rest.split('/');
    let host = parts
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    Some((
        host,
        parts
            .filter(|part| !part.is_empty())
            .take(2)
            .collect(),
    ))
}

/// A part of a path that only follows the version, as in `/v1.2.tar.gz`, is not new.
fn new_address(old: &SrcInfo, new: &SrcInfo) -> bool {
    let known: Vec<_> = old
        .sources
        .iter()
        .filter_map(|source| address(source))
        .collect();
    new.sources
        .iter()
        .filter_map(|source| address(source))
        .any(|(host, parts)| {
            !known
                .iter()
                .any(|(old_host, old_parts)| {
                    *old_host == host
                        && old_parts.len() == parts.len()
                        && old_parts
                            .iter()
                            .zip(&parts)
                            .all(|(before, after)| {
                                before == after || moved(before, &old.pkgver, &new.pkgver) == *after
                            })
                })
        })
}

fn checksum_off(old: &SrcInfo, new: &SrcInfo) -> bool {
    let same = |before: &str, after: &str| {
        before == after || moved(before, &old.pkgver, &new.pkgver) == after
    };
    new.sources
        .iter()
        .zip(&new.summed)
        .enumerate()
        .filter(|(_, (_, summed))| !**summed)
        .any(|(at, (source, _))| {
            // One that cannot be found again is taken for the one that stood in its place.
            let before = old
                .sources
                .iter()
                .position(|before| same(before, source))
                .or_else(|| {
                    let before = old.sources.get(at)?;
                    let gone = !new
                        .sources
                        .iter()
                        .any(|after| same(before, after));
                    gone.then_some(at)
                });
            before.is_some_and(|at| old.summed[at])
        })
}

/// A list of what is allowed, because a list of what is not misses `pkgver=2;COMMAND`.
fn version_only(
    before: &Before<'_>,
    files: &Files,
    srcinfo: &SrcInfo,
    changes: &[FileChange],
) -> bool {
    !changes.is_empty()
        && version_text(&srcinfo.pkgver)
        && changes.iter().all(|change| {
            let (Some(old), Some(new)) = (
                before.files.get(&change.name),
                files.get(&change.name),
            ) else {
                return false;
            };
            if old.exec != new.exec {
                return false;
            }
            let (mut removed, mut added) = (Vec::new(), Vec::new());
            for row in &change.rows {
                match row {
                    Row::Removed(line) => removed.push(line),
                    Row::Added(line) => added.push(line),
                    _ => {}
                }
            }
            match change.name.as_str() {
                PKGBUILD => [(old, &removed), (new, &added)]
                    .into_iter()
                    .all(|(file, lines)| {
                        let harmless = harmless(file.text().unwrap_or(""));
                        lines
                            .iter()
                            .all(|line| harmless[line.number - 1])
                    }),
                srcinfo::NAME => {
                    for lines in [&mut removed, &mut added] {
                        lines.retain(|line| !harmless_info(line.text()));
                    }
                    removed.len() == added.len()
                        && removed
                            .iter()
                            .zip(&added)
                            .all(|(old, new)| {
                                let (old, new) = (old.text(), new.text());
                                old.replace(&before.srcinfo.version, &srcinfo.version) == new
                                    || old.replace(&before.srcinfo.pkgver, &srcinfo.pkgver) == new
                            })
                }
                _ => false,
            }
        })
}

fn version_text(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+~:".contains(&b))
}

fn checksum(text: &str) -> bool {
    text == "SKIP"
        || ((8..=128).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_hexdigit()))
}

/// `text` without one pair of quotes around it.
fn unquoted(text: &str) -> &str {
    ['\'', '"']
        .into_iter()
        .find_map(|quote| {
            text.strip_prefix(quote)?
                .strip_suffix(quote)
        })
        .unwrap_or(text)
}

/// Whether `text` is checksums and at most one `)` behind them, and if so whether the `)` is
/// there.
fn checksums(text: &str) -> Option<bool> {
    let (inner, closed) = match text.strip_suffix(')') {
        Some(inner) => (inner, true),
        None => (text, false),
    };
    let mut words = inner
        .split([' ', '\t'])
        .filter(|word| !word.is_empty())
        .peekable();
    if words.peek().is_none() && !closed {
        return None;
    }
    words
        .all(|word| checksum(unquoted(word)))
        .then_some(closed)
}

/// For each line of a PKGBUILD whether it only sets a version or checksums.
fn harmless(text: &str) -> Vec<bool> {
    let mut quotes = Quotes::default();
    let mut harmless = Vec::new();
    // The line where the open checksum array starts.
    let mut array = None;
    for line in text.split_inclusive('\n') {
        let line = line.strip_suffix('\n').unwrap_or(line);
        let sums = if array.is_some() {
            checksums(line)
        } else if quotes.outside() {
            line.split_once("=(")
                .filter(|(name, _)| is_sums(name))
                .and_then(|(_, rest)| if rest.is_empty() { Some(false) } else { checksums(rest) })
        } else {
            None
        };
        let version = array.is_none()
            && quotes.outside()
            && line
                .split_once('=')
                .is_some_and(|(name, value)| {
                    matches!(name, "pkgver" | "pkgrel" | "epoch") && version_text(unquoted(value))
                });
        if sums.is_none()
            && let Some(start) = array
        {
            // Any other line in the array becomes a command when a changed `)` stands above it.
            harmless[start..].fill(false);
        }
        array = (sums == Some(false)).then(|| array.unwrap_or(harmless.len()));
        quotes.read(line);
        harmless.push(version || sums.is_some());
    }
    harmless
}

/// The same for a line of `.SRCINFO`.
fn harmless_info(line: &str) -> bool {
    line.trim_start_matches('\t')
        .split_once(" = ")
        .is_some_and(|(key, value)| match key {
            "pkgver" | "pkgrel" | "epoch" => version_text(value),
            key => is_sums(key) && checksum(value),
        })
}

/// Follows the quotes of a shell script line by line. What it cannot follow counts as quoted,
/// which costs only a label.
#[derive(Default)]
struct Quotes {
    /// `$` stands for `$'`.
    open: Option<char>,
    /// The last line goes on in the next one.
    continued: bool,
    here_document: bool,
}

impl Quotes {
    fn outside(&self) -> bool {
        self.open.is_none() && !self.continued && !self.here_document
    }

    fn read(&mut self, line: &str) {
        self.continued = false;
        let mut before = ' ';
        let mut characters = line.char_indices();
        while let Some((at, character)) = characters.next() {
            match (self.open, character) {
                (Some('"' | '$') | None, '\\') => {
                    self.continued = characters.next().is_none();
                }
                (Some('$'), '\'') => self.open = None,
                (Some(open), _) if open == character && open != '$' => self.open = None,
                (Some(_), _) => {}
                (None, '\'') if before == '$' => self.open = Some('$'),
                (None, '\'' | '"') => self.open = Some(character),
                (None, '#') if matches!(before, ' ' | '\t' | ';' | '&' | '|' | '(' | ')') => {
                    return;
                }
                (None, '<') if line[at..].starts_with("<<") => {
                    if line[at..].starts_with("<<<") {
                        characters.nth(1);
                    } else {
                        self.here_document = true;
                    }
                }
                _ => {}
            }
            before = character;
        }
    }
}
