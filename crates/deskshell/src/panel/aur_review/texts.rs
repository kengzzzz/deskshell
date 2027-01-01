//! The texts of the review, written once per change and not per frame.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::time::SystemTime;

use deskshell_core::launcher::web::encode_uri_component;
use deskshell_pacman::review::{Label, Loaded, Needs, Problem, Stand, Waiting, shown};
use deskshell_system::Updates;
use deskshell_system::install::Kind;

use super::Fetched;
use crate::aur::Inputs;
use crate::aur::desk::Entry;
use crate::aur::step::{self, Way};
use crate::updates::View;
use crate::updates::list::ago;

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

fn change(waiting: &Waiting) -> String {
    let installed = waiting
        .packages
        .first()
        .map_or("", |member| member.installed.as_str());
    let old = shown(installed);
    // The version of such a package is known only after its build.
    if waiting.from_vcs() {
        return format!("{old}, new files on the AUR");
    }
    format!("{old} → {}", shown(&waiting.version))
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
        Some(name) => format!("by {}, changed {changed}", shown(name)),
        None => format!("without a maintainer, changed {changed}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hue {
    Calm,
    Now,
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
        out.push_str(&shown(name));
    }
    out
}

/// Four lines fit without a scroll, so what the approval installs comes first.
fn needs(needs: &Needs) -> Vec<Need> {
    let mut out = Vec::new();
    let mut add = |symbol, text, key| out.push(Need { symbol, text, key });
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
    if let Some(reason) = &needs.unknown {
        add(
            "warning",
            format!(
                "The check for missing packages failed: {}",
                shown(reason)
            ),
            None,
        );
    }
    for base in &needs.waits_for {
        add(
            "hourglass_top",
            format!("Needs {} first", shown(base)),
            None,
        );
    }
    for name in &needs.aur_only {
        add(
            "block",
            format!("Needs {}, which is only in the AUR", shown(name)),
            None,
        );
    }
    for reason in &needs.unfit {
        add("block", shown(reason), None);
    }
    for choice in &needs.choices {
        add(
            "alt_route",
            format!(
                "Needs {}. Install {} first",
                shown(&choice.need),
                list(&choice.packages, " or ")
            ),
            None,
        );
    }
    for (index, key) in needs.keys.iter().enumerate() {
        add(
            "key",
            format!("Needs key {}", shown(key)),
            key_command(key).map(|_| index),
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
                .map(|label| (label.to_string(), hue(label)))
                .collect(),
            files: loaded
                .changes
                .iter()
                .map(|change| FileText {
                    name: shown(&change.name),
                    added: count("+", change.added),
                    removed: count("-", change.removed),
                })
                .collect(),
            needs: needs(&loaded.needs),
        }
    }
}

pub fn checked(updates: &Updates, now: SystemTime, out: &mut String) {
    out.clear();
    out.push_str("from the official repositories");
    if updates.checking {
        out.push_str(", checking again…");
    } else if let Some(at) = updates.checked_at {
        out.push_str(", checked ");
        ago(now, at, out);
    }
}

/// Where the official updates are, for the first row of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Waits(u32),
    Runs(u32),
    Done(u32),
}

impl System {
    pub fn of(inputs: Inputs<'_>, run: &View) -> Option<Self> {
        let way = inputs.way;
        match step::now(run) {
            Some(Kind::Install) => {
                // A run of a shell before this one has no way.
                let total = u32::try_from(run.total).unwrap_or(0);
                let count = if way.system > 0 { way.system } else { total };
                let state = if run.auth_visible { Self::Waits } else { Self::Runs };
                (count > 0).then(|| state(count))
            }
            Some(_) if way.system > 0 => Some(Self::Done(way.system)),
            _ => inputs
                .official
                .filter(|count| *count > 0)
                .map(Self::Waits),
        }
    }

    pub fn foot(self) -> &'static str {
        match self {
            Self::Waits(_) => {
                "There is nothing to review here. pacman installs these when you start the update."
            }
            Self::Runs(_) => "There is nothing to review here. pacman installs these now.",
            Self::Done(_) => "",
        }
    }
}

/// One package in the list on the left, or the system above them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRow {
    pub base: String,
    pub change: String,
    pub label: String,
    pub hue: Hue,
    pub symbol: &'static str,
    pub skipped: bool,
}

/// Where the build run is with a package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Build {
    Done,
    Now,
    Next,
}

impl Build {
    /// None for a package that the run does not build, or not from the files approved now.
    pub fn of(entry: &Entry, run: &View, way: &Way) -> Option<Self> {
        if !run.active || run.kind != Kind::AurBuild {
            return None;
        }
        let place = |wanted: &str| {
            way.builds
                .iter()
                .position(|(known, _)| known == wanted)
        };
        let own = place(&entry.waiting.base)?;
        if way.builds[own].1 != entry.approval.as_ref()?.digest {
            return None;
        }
        Some(match own.cmp(&place(&run.item)?) {
            Ordering::Less => Self::Done,
            Ordering::Equal => Self::Now,
            Ordering::Greater => Self::Next,
        })
    }
}

impl ListRow {
    pub fn system(system: System) -> Self {
        let (count, symbol, label, hue) = match system {
            System::Waits(count) => (count, "package_2", "Nothing to review", Hue::Calm),
            System::Runs(count) => (count, "progress_activity", "Updating", Hue::Now),
            System::Done(count) => (count, "check", "Updated", Hue::Good),
        };
        Self {
            base: String::from("System"),
            change: format!(
                "{count} package{}",
                if count == 1 { "" } else { "s" }
            ),
            label: label.to_owned(),
            hue,
            symbol,
            skipped: false,
        }
    }

    pub fn new(
        entry: &Entry,
        fetched: Option<&Result<Fetched, Problem>>,
        skipped: bool,
        build: Option<Build>,
    ) -> Self {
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
            Stand::Approved => match build {
                None => ("check", String::from("Approved"), Hue::Good),
                Some(Build::Next) => (
                    "check",
                    String::from("Approved, builds next"),
                    Hue::Good,
                ),
                Some(Build::Now) => (
                    "progress_activity",
                    String::from("Building"),
                    Hue::Now,
                ),
                Some(Build::Done) => ("inventory_2", String::from("Built"), Hue::Good),
            },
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
                    Some(Err(Problem::Done)) => (String::from("Up to date"), Hue::Calm),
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
            base: shown(&entry.waiting.base),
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
    use deskshell_pacman::review::{Choice, Member, Tool};

    use super::*;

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
        assert_eq!(shown("a\u{202e}b"), "aU+202Eb");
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
                need: String::from("example-runtime"),
                packages: owned(&["example-a", "example-b", "example-c"]),
            }],
            aur_only: owned(&["example-lib"]),
            unfit: owned(&["Needs example-tool>=4. The repository has example-tool 3-1"]),
            waits_for: owned(&["example-base 2"]),
            keys: owned(&["nokey"]),
            unknown: Some(String::from("core is not there")),
        };
        assert_eq!(
            texts(&all),
            [
                "Installs example-cc and example-make too",
                "The check for missing packages failed: core is not there",
                "Needs example-base 2 first",
                "Needs example-lib, which is only in the AUR",
                "Needs example-tool>=4. The repository has example-tool 3-1",
                "Needs example-runtime. Install example-a, example-b or example-c first",
                "Needs key nokey",
            ]
        );
        assert_eq!(
            page("a b"),
            "https://aur.archlinux.org/pkgbase/a%20b"
        );
    }
}
