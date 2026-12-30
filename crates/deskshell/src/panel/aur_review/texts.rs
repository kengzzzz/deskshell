//! The texts of the review, written once per change and not per frame.

use std::fmt::Write as _;

use deskshell_core::launcher::web::encode_uri_component;

use super::Fetched;
use crate::aur::desk::Entry;
use crate::aur::review::{Label, Loaded, Needs, Part, Problem, Stand, Waiting, parts};

const PAGE: &str = "https://aur.archlinux.org/pkgbase/";
const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

pub fn page(base: &str) -> String {
    format!("{PAGE}{}", encode_uri_component(base))
}

/// `validpgpkeys` can hold any text, and this one ends in a terminal.
pub fn key_command(key: &str) -> Option<String> {
    let hex = key.len() == 40
        && key
            .bytes()
            .all(|c| c.is_ascii_hexdigit());
    hex.then(|| format!("gpg --recv-keys {key}"))
}

/// `12431` as `12,431`.
pub fn grouped(number: usize, out: &mut String) {
    let start = out.len();
    let _ = write!(out, "{number}");
    let mut at = out.len();
    while at > start + 3 {
        at -= 3;
        out.insert(at, ',');
    }
}

/// Text from the AUR on one line, with hidden characters as codes.
fn coded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for part in parts(text) {
        match part {
            Part::Plain(run) | Part::Marked(run) => out.push_str(run),
            Part::Code(c) => {
                let _ = write!(out, "U+{:04X}", u32::from(c));
            }
        }
    }
    out
}

fn follows_a_branch(name: &str) -> bool {
    ["-git", "-svn", "-hg", "-bzr"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

fn change(waiting: &Waiting) -> String {
    let installed = waiting
        .packages
        .first()
        .map_or("", |member| member.installed.as_str());
    let old = coded(installed);
    // The version of such a package is known only after its build.
    if waiting
        .packages
        .iter()
        .any(|member| follows_a_branch(&member.name))
    {
        return format!("{old}, new files on the AUR");
    }
    format!("{old} → {}", coded(&waiting.version))
}

fn age(now: i64, then: i64) -> String {
    let seconds = (now - then).max(0);
    let (count, unit) = if seconds < HOUR {
        (seconds / 60, "minute")
    } else if seconds < 2 * DAY {
        (seconds / HOUR, "hour")
    } else {
        (seconds / DAY, "day")
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

fn by(waiting: &Waiting, now: i64) -> String {
    let changed = age(now, waiting.last_modified);
    match &waiting.maintainer {
        Some(name) => format!("by {}, changed {changed}", coded(name)),
        None => format!("without a maintainer, changed {changed}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hue {
    Calm,
    Good,
    Look,
    Bad,
}

fn hue(label: &Label) -> Hue {
    match label {
        Label::VersionOnly => Hue::Good,
        Label::Age(_) | Label::NeverReviewed | Label::Large(_) => Hue::Calm,
        Label::InstallScript | Label::NewAddress | Label::ChecksumOff | Label::NewMaintainer => {
            Hue::Look
        }
    }
}

fn label_text(label: &Label) -> String {
    match label {
        Label::Large(lines) => {
            let mut out = String::from("Large change, ");
            grouped(*lines, &mut out);
            out.push_str(" lines");
            out
        }
        label => label.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub symbol: &'static str,
    pub text: String,
    /// The index of a signing key whose command can be copied.
    pub key: Option<usize>,
}

fn list(names: &[String], last: &str) -> String {
    let mut out = String::new();
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            out.push_str(if index + 1 == names.len() { last } else { ", " });
        }
        out.push_str(&coded(name));
    }
    out
}

fn needs(needs: &Needs) -> Vec<Need> {
    let mut out = Vec::new();
    let mut add = |symbol, text, key| out.push(Need { symbol, text, key });
    if let Some(reason) = &needs.unknown {
        add(
            "warning",
            format!(
                "The check for missing packages failed: {}",
                coded(reason)
            ),
            None,
        );
    }
    for base in &needs.waits_for {
        add(
            "hourglass_top",
            format!("Needs {} first", coded(base)),
            None,
        );
    }
    for name in &needs.aur_only {
        add(
            "block",
            format!("Needs {}, which is only in the AUR", coded(name)),
            None,
        );
    }
    for choice in &needs.choices {
        add(
            "alt_route",
            format!(
                "Needs {}. Install {} first",
                coded(&choice.name),
                list(&choice.packages, " or ")
            ),
            None,
        );
    }
    for (index, key) in needs.keys.iter().enumerate() {
        add(
            "key",
            format!("Needs key {}", coded(key)),
            key_command(key).map(|_| index),
        );
    }
    if !needs.tools.is_empty() {
        let names: Vec<_> = needs
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        add(
            "download",
            format!("Installs {} too", list(&names, " and ")),
            None,
        );
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileText {
    pub name: String,
    pub added: String,
    pub removed: String,
}

/// Of the fetched files, so it never changes while they are on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts {
    pub change: String,
    pub by: String,
    pub labels: Vec<(String, Hue)>,
    pub files: Vec<FileText>,
    pub needs: Vec<Need>,
}

impl Texts {
    pub fn new(loaded: &Loaded, now: i64) -> Self {
        let count = |sign, number| {
            let mut out = String::from(sign);
            grouped(number, &mut out);
            out
        };
        Self {
            change: change(&loaded.waiting),
            by: by(&loaded.waiting, now),
            labels: loaded
                .labels
                .iter()
                .map(|label| (label_text(label), hue(label)))
                .collect(),
            files: loaded
                .changes
                .iter()
                .map(|change| FileText {
                    name: coded(&change.name),
                    added: count("+", change.added),
                    removed: count("-", change.removed),
                })
                .collect(),
            needs: needs(&loaded.needs),
        }
    }
}

/// One package in the list on the left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRow {
    pub base: String,
    pub change: String,
    pub label: String,
    pub hue: Hue,
    pub symbol: &'static str,
    pub skipped: bool,
}

impl ListRow {
    pub fn new(entry: &Entry, fetched: Option<&Result<Fetched, Problem>>, skipped: bool) -> Self {
        let texts = fetched
            .and_then(|fetched| fetched.as_ref().ok())
            .map(|fetched| &fetched.texts);
        let (symbol, label, hue) = match entry.stand() {
            Stand::Ready => (
                "inventory_2",
                String::from("Ready to install"),
                Hue::Good,
            ),
            Stand::Approved if entry.needs.blocks() => (
                "hourglass_top",
                String::from("Approved, waits"),
                Hue::Look,
            ),
            Stand::Approved => ("check", String::from("Approved"), Hue::Good),
            Stand::Failed => ("error", String::from("Build failed"), Hue::Bad),
            Stand::ToReview => {
                let (label, hue) = match fetched {
                    None => (String::from("Fetching the files…"), Hue::Calm),
                    Some(Err(Problem::Unreachable(_))) => {
                        (String::from("AUR not reached"), Hue::Look)
                    }
                    Some(Err(Problem::NotPublished)) => {
                        (String::from("Not published yet"), Hue::Calm)
                    }
                    Some(Err(Problem::Refused(_))) => {
                        (String::from("Cannot be reviewed"), Hue::Look)
                    }
                    Some(Ok(fetched)) => fetched
                        .texts
                        .labels
                        .first()
                        .cloned()
                        .unwrap_or_else(|| (String::from("To review"), Hue::Calm)),
                };
                ("rate_review", label, hue)
            }
        };
        Self {
            base: coded(&entry.waiting.base),
            change: texts.map_or_else(
                || change(&entry.waiting),
                |texts| texts.change.clone(),
            ),
            label: if skipped { String::from("Skipped") } else { label },
            hue: if skipped { Hue::Calm } else { hue },
            symbol,
            skipped,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aur::review::{Choice, Member, Tool};

    fn waiting(name: &str, installed: &str, version: &str) -> Waiting {
        Waiting {
            base: name.to_owned(),
            packages: vec![Member { name: name.to_owned(), installed: installed.to_owned() }],
            version: version.to_owned(),
            maintainer: Some(String::from("someone")),
            last_modified: 0,
            url_path: String::new(),
            stand: Stand::ToReview,
        }
    }

    #[test]
    fn numbers_are_grouped() {
        for (number, text) in
            [(0, "0"), (999, "999"), (1000, "1,000"), (12431, "12,431"), (1234567, "1,234,567")]
        {
            let mut out = String::from("+");
            grouped(number, &mut out);
            assert_eq!(out, format!("+{text}"));
        }
    }

    #[test]
    fn a_branch_package_names_no_new_version() {
        assert_eq!(
            change(&waiting("example-tool", "2.4.1-1", "2.5.0-1")),
            "2.4.1-1 → 2.5.0-1"
        );
        assert_eq!(
            change(&waiting("example-theme-git", "r96", "r70")),
            "r96, new files on the AUR"
        );
    }

    #[test]
    fn hidden_characters_in_names_are_codes() {
        assert_eq!(coded("a\u{202e}b"), "aU+202Eb");
        let mut odd = waiting("example-tool", "1", "2");
        odd.maintainer = Some(String::from("some\u{200b}one"));
        assert_eq!(
            by(&odd, 5 * HOUR),
            "by someU+200Bone, changed 5 hours ago"
        );
        odd.maintainer = None;
        assert_eq!(
            by(&odd, 3 * DAY),
            "without a maintainer, changed 3 days ago"
        );
    }

    #[test]
    fn only_a_whole_key_gets_a_command() {
        let key = "0123456789ABCDEF0123456789ABCDEF01234567";
        assert_eq!(
            key_command(key).as_deref(),
            Some("gpg --recv-keys 0123456789ABCDEF0123456789ABCDEF01234567")
        );
        assert_eq!(key_command(&key[1..]), None);
        assert_eq!(
            key_command("0123456789ABCDEF0123456789ABCDEF;touch x"),
            None
        );
    }

    #[test]
    fn what_a_package_needs_first() {
        let texts = |needs: &Needs| {
            super::needs(needs)
                .into_iter()
                .map(|need| need.text)
                .collect::<Vec<_>>()
        };
        let owned = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        assert!(texts(&Needs::default()).is_empty());
        let tool = |name: &str| Tool { name: name.to_owned(), version: String::from("1-1") };
        let all = Needs {
            tools: vec![tool("example-cc"), tool("example-make")],
            choices: vec![Choice {
                name: String::from("example-runtime"),
                packages: owned(&["example-a", "example-b", "example-c"]),
            }],
            aur_only: owned(&["example-lib"]),
            waits_for: owned(&["example-base 2"]),
            keys: owned(&["nokey"]),
            unknown: Some(String::from("core is not there")),
        };
        assert_eq!(
            texts(&all),
            [
                "The check for missing packages failed: core is not there",
                "Needs example-base 2 first",
                "Needs example-lib, which is only in the AUR",
                "Needs example-runtime. Install example-a, example-b or example-c first",
                "Needs key nokey",
                "Installs example-cc and example-make too",
            ]
        );
        assert_eq!(
            page("a b"),
            "https://aur.archlinux.org/pkgbase/a%20b"
        );
    }
}
