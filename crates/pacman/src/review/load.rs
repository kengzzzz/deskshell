//! One package as the panel shows it, fetched from the AUR and compared with the approval.

use std::cmp::Ordering;
use std::fmt;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tracing::warn;

use super::diff::{FileChange, PKGBUILD, changes};
use super::digest::Digest;
use super::files::{Files, MAX_ARCHIVE, Refused};
use super::labels::{Before, Label, is_script, labels};
use super::needs::{Needs, needs};
use super::srcinfo::{self, SrcInfo};
use super::store::{Approval, Store};
use super::waiting::{Disk, Stand, Waiting, by_base};
use crate::vercmp::vercmp;
use crate::{Config, aur, fetch};

const DEADLINE: Duration = Duration::from_secs(30);
/// The AUR's server can send an archive again for some minutes after a change. In seconds.
const CACHED: i64 = 15 * 60;

/// The AUR packs an archive on demand and fails when several are asked for together.
static DOWNLOAD: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub waiting: Waiting,
    pub files: Files,
    pub digest: Digest,
    pub srcinfo: SrcInfo,
    /// Empty when these files are approved already.
    pub changes: Vec<FileChange>,
    pub labels: Vec<Label>,
    pub needs: Needs,
    /// Fetched so soon after the change that they can be the files from before it.
    pub early: bool,
}

/// Display is the text for the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// A new try can help.
    Unreachable(String),
    /// These files cannot be reviewed.
    Refused(String),
    NotPublished,
    /// The files are the installed ones, or the package was updated by hand.
    Done,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable(reason) | Self::Refused(reason) => reason,
            Self::NotPublished => "The AUR has not published the files yet",
            Self::Done => "It is up to date",
        })
    }
}

impl std::error::Error for Problem {}

impl From<Refused> for Problem {
    fn from(refused: Refused) -> Self {
        Self::Refused(refused.to_string())
    }
}

impl Loaded {
    /// `before` is the last approval with its files, and `now` is Unix time.
    pub fn new(
        waiting: Waiting,
        files: Files,
        srcinfo: SrcInfo,
        before: Option<(&Approval, &Files)>,
        needs: Needs,
        now: i64,
    ) -> Self {
        let before = before.map(|(approval, files)| Before {
            approval,
            files,
            srcinfo: SrcInfo::of(files, std::env::consts::ARCH).unwrap_or_default(),
        });
        let changes = changes(
            before
                .as_ref()
                .map(|before| before.files),
            &files,
            |name| {
                is_script(name, &srcinfo)
                    || before
                        .as_ref()
                        .is_some_and(|before| is_script(name, &before.srcinfo))
            },
        );
        let labels = labels(
            before.as_ref(),
            &files,
            &srcinfo,
            &changes,
            waiting.maintainer.as_deref(),
            waiting.last_modified,
            now,
        );
        let digest = files.digest();
        let early = early(&waiting, now);
        Self { waiting, files, digest, srcinfo, changes, labels, needs, early }
    }

    /// Whether every new file can be shown, so an approval is possible at all.
    pub fn approvable(&self) -> bool {
        !self
            .changes
            .iter()
            .any(|change| change.binary)
    }

    /// The approval of exactly these files, for [`Store::approve`]. An early one has a date one
    /// second before the AUR's, so the files are asked for again after the install.
    pub fn approval(&self) -> Approval {
        Approval {
            base: self.waiting.base.clone(),
            digest: self.digest,
            version: self.srcinfo.version.clone(),
            packages: self
                .waiting
                .packages
                .iter()
                .map(|member| member.name.clone())
                .collect(),
            maintainer: self.waiting.maintainer.clone(),
            last_modified: self.waiting.last_modified - i64::from(self.early),
            time: unix(SystemTime::now()),
        }
    }
}

fn early(waiting: &Waiting, now: i64) -> bool {
    now.saturating_sub(waiting.last_modified) < CACHED
}

fn unix(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// Asks the AUR about the package again, fetches its files and compares them with the
/// approved ones. Blocking, and only one download runs at a time.
///
/// `kept` is an earlier answer. Its files are taken again as long as the AUR names no later date,
/// apart from early ones.
///
/// It also stores the new date of files that are approved already, so ask [`stands`] again
/// after it.
///
/// [`stands`]: super::stands
pub fn load(
    config: &Config,
    waiting: &Waiting,
    kept: Option<&Loaded>,
    now: SystemTime,
) -> Result<Loaded, Problem> {
    let now = unix(now);
    let agent = fetch::agent(config.env_proxy);
    let mut names: Vec<&str> = waiting
        .packages
        .iter()
        .map(|member| member.name.as_str())
        .collect();
    names.sort_unstable();
    let infos = aur::info(
        &agent,
        &config.aur,
        &names,
        Instant::now() + DEADLINE,
    )
    .map_err(|error| unanswered(&error))?;
    let fresh = by_base(infos, &names)
        .into_iter()
        .find(|fresh| fresh.base == waiting.base)
        .ok_or_else(|| {
            Problem::Refused(String::from(
                "The AUR does not have this package any more",
            ))
        })?;
    let files = match kept.filter(|kept| {
        !kept.early
            && kept.waiting.base == fresh.base
            && fresh.last_modified <= kept.waiting.last_modified
    }) {
        Some(kept) => kept.files.clone(),
        None => download(config, &agent, &fresh)?,
    };
    if files.get(PKGBUILD).is_none() {
        return Err(Problem::Refused(format!("{PKGBUILD} is missing")));
    }
    let srcinfo = SrcInfo::of(&files, &config.machine).map_err(Problem::Refused)?;
    if srcinfo.base != fresh.base {
        return Err(Problem::Refused(format!(
            "{} names another package",
            srcinfo::NAME
        )));
    }
    if vercmp(&srcinfo.version, &fresh.version) == Ordering::Less {
        return Err(Problem::NotPublished);
    }

    let digest = files.digest();
    let early = early(&fresh, now);
    let store = Store::new(config.state.clone());
    let approval = store.approval(&fresh.base);
    if let Some(approval) = &approval {
        if approval.digest != digest && approval.last_modified > fresh.last_modified {
            return Err(Problem::NotPublished);
        }
        let noted = if approval.digest != digest {
            store.unseen(&fresh.base, fresh.last_modified)
        } else if early {
            Ok(())
        } else {
            store.seen(&fresh.base, fresh.last_modified)
        };
        if let Err(err) = noted {
            warn!(base = fresh.base, %err, "cannot store the date of the approved files");
        }
    }
    let (conf, local) =
        crate::read_system(config).map_err(|err| Problem::Unreachable(err.to_string()))?;
    let fresh = Disk::new(&store, &local, &conf)
        .settle(fresh)
        .ok_or(Problem::Done)?;
    if early
        && fresh.stand == Stand::ToReview
        && approval
            .as_ref()
            .is_some_and(|approval| approval.digest == digest)
    {
        return Err(Problem::NotPublished);
    }
    // Without its files an approval is nothing to compare with, so everything is new.
    let before = approval.as_ref().and_then(|approval| {
        let files = store
            .files(&approval.base, &approval.digest)
            .inspect_err(
                |err| warn!(base = approval.base, %err, "the approved files cannot be read"),
            )
            .ok()?;
        Some((approval, files))
    });
    let names: Vec<String> = fresh
        .packages
        .iter()
        .map(|member| member.name.clone())
        .collect();
    let needs = needs(config, &srcinfo, &names);
    Ok(Loaded::new(
        fresh,
        files,
        srcinfo,
        before
            .as_ref()
            .map(|(approval, files)| (*approval, files)),
        needs,
        now,
    ))
}

fn unanswered(error: &str) -> Problem {
    Problem::Unreachable(format!("The AUR did not answer: {error}"))
}

fn download(config: &Config, agent: &ureq::Agent, fresh: &Waiting) -> Result<Files, Problem> {
    if !fresh.url_path.starts_with('/') {
        return Err(Problem::Refused(String::from(
            "The AUR names no archive",
        )));
    }
    let url = format!("{}{}", origin(&config.aur), fresh.url_path);
    let archive = {
        let _one = DOWNLOAD
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        fetch::bytes(
            agent,
            &url,
            MAX_ARCHIVE,
            Instant::now() + DEADLINE,
        )
        .map_err(|error| unanswered(&error))?
    };
    Ok(Files::unpack(&fresh.base, &archive)?)
}

/// The scheme and the host of `url`.
fn origin(url: &str) -> &str {
    let host = url
        .find("://")
        .map_or(0, |at| at + "://".len());
    let end = url[host..]
        .find('/')
        .map_or(url.len(), |at| host + at);
    &url[..end]
}
