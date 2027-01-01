//! The AUR packages with something to do, worked out from the last check and the disk.

use std::cmp::Ordering;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashSet};
use std::io;

use tracing::warn;

use super::from_vcs;
use super::store::{Approval, Ready, Store, stamp, valid_name};
use crate::aur::Info;
use crate::db::Local;
use crate::vercmp::vercmp;
use crate::{Config, Error, PacmanConf, Update};

/// One AUR base with something to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub base: String,
    /// The installed packages of the base, by name. An approval covers these.
    pub packages: Vec<Member>,
    /// The version on the AUR, or the approved one when the AUR did not name it.
    pub version: String,
    pub maintainer: Option<String>,
    pub last_modified: i64,
    /// Empty when the AUR did not name it.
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

impl Waiting {
    /// Whether an update can come without a newer version, as with `-git` packages.
    pub fn from_vcs(&self) -> bool {
        from_vcs(
            &self.base,
            self.packages
                .iter()
                .map(|member| member.name.as_str()),
        )
    }

    fn newer(&self, version: &str) -> bool {
        self.packages
            .iter()
            .any(|member| vercmp(version, &member.installed) == Ordering::Greater)
    }

    /// The entries for the count. One without a newer version has an empty new one.
    pub(crate) fn updates(&self) -> impl Iterator<Item = Update> {
        let vcs = self.from_vcs();
        self.packages
            .iter()
            .filter_map(move |member| {
                let newer = vercmp(&self.version, &member.installed) == Ordering::Greater;
                (newer || vcs).then(|| Update {
                    name: member.name.clone(),
                    old: member.installed.clone(),
                    new: if newer { self.version.clone() } else { String::new() },
                    aur: true,
                })
            })
    }
}

/// The installed packages and the results of the last build.
pub(crate) struct Disk<'a> {
    pub store: &'a Store,
    pub local: &'a [Local],
    ready: Option<Ready>,
}

impl<'a> Disk<'a> {
    /// `local` is sorted by name.
    pub fn new(store: &'a Store, local: &'a [Local], conf: &PacmanConf) -> Self {
        // A result from before a change by pacman is dropped at the install, so it is none.
        let ready = store
            .ready()
            .filter(|ready| stamp(&conf.db_path).is_ok_and(|stamp| stamp == ready.stamp));
        Self { store, local, ready }
    }

    pub fn package(&self, name: &str) -> Option<&'a Local> {
        self.local
            .binary_search_by(|package| package.name.as_str().cmp(name))
            .ok()
            .map(|at| &self.local[at])
    }

    /// An older version than the approved one was installed by hand after it. A `-git` package
    /// cannot tell, because the approval has the version of the AUR and not the built one.
    fn went_back(&self, approval: &Approval) -> bool {
        let names = || {
            approval
                .packages
                .iter()
                .map(String::as_str)
        };
        !from_vcs(&approval.base, names())
            && names()
                .filter_map(|name| self.package(name))
                .any(|package| vercmp(&approval.version, &package.version) == Ordering::Greater)
    }

    /// Sets what is installed and the stand. `None` when nothing is left to do.
    pub fn settle(&self, mut waiting: Waiting) -> Option<Waiting> {
        let mut built = i64::MAX;
        waiting.packages.retain_mut(|member| {
            let Some(package) = self
                .package(&member.name)
                .filter(|package| !package.ignored)
            else {
                return false;
            };
            member
                .installed
                .clone_from(&package.version);
            built = built.min(package.build_date);
            true
        });
        if waiting.packages.is_empty() {
            return None;
        }
        waiting.stand = self.stand(&waiting, built)?;
        Some(waiting)
    }

    fn stand(&self, waiting: &Waiting, built: i64) -> Option<Stand> {
        let base = &waiting.base;
        let vcs = waiting.from_vcs();
        let approval = self.store.approval(base);
        let installed = approval
            .as_ref()
            .is_some_and(|approval| {
                self.store.installed(base) == Some(approval.digest) && !self.went_back(approval)
            });
        let open = approval
            .as_ref()
            .filter(|approval| !installed && (vcs || waiting.newer(&approval.version)));
        if let Some(approval) = open
            && self
                .ready
                .as_ref()
                .is_some_and(|ready| {
                    ready
                        .bases
                        .iter()
                        .any(|ready| ready.base == *base && ready.digest == approval.digest)
                })
        {
            return Some(Stand::Ready);
        }
        let later = match &approval {
            // One second is an early approval. It is built, and asked for again after the install.
            Some(approval) => {
                waiting.last_modified > approval.last_modified + i64::from(open.is_some())
            }
            None => waiting.last_modified > built,
        };
        let update = waiting.newer(&waiting.version) || (vcs && later);
        // The approved files are the ones on the AUR as long as the date there is the same.
        let settled = approval.is_some() && !later && (installed || open.is_some());
        if update && !settled {
            return Some(Stand::ToReview);
        }
        let failed = self.store.failed(base);
        open.map(|approval| {
            if failed.is_some_and(|failure| failure.digest == approval.digest) {
                Stand::Failed
            } else {
                Stand::Approved
            }
        })
    }
}

/// The answers of the AUR for the installed packages `names`, which are sorted. Their stands
/// are not settled yet.
pub(crate) fn by_base(infos: Vec<Info>, names: &[&str]) -> Vec<Waiting> {
    let mut bases: BTreeMap<String, Waiting> = BTreeMap::new();
    for info in infos {
        if names
            .binary_search(&info.name.as_str())
            .is_err()
        {
            continue;
        }
        if !valid_name(&info.base) {
            warn!(
                name = info.name,
                base = info.base,
                "the AUR names an impossible base"
            );
            continue;
        }
        let member = Member { name: info.name, installed: String::new() };
        match bases.entry(info.base) {
            Entry::Occupied(mut entry) => entry.get_mut().packages.push(member),
            Entry::Vacant(entry) => {
                let base = entry.key().clone();
                let url_path = info
                    .url_path
                    .map_or_else(String::new, |path| archive_path(&path, &base));
                entry.insert(Waiting {
                    base,
                    packages: vec![member],
                    version: info.version,
                    maintainer: info.maintainer,
                    last_modified: info.last_modified,
                    url_path,
                    stand: Stand::ToReview,
                });
            }
        }
    }
    let mut bases: Vec<Waiting> = bases.into_values().collect();
    for waiting in &mut bases {
        waiting
            .packages
            .sort_unstable_by(|a, b| a.name.cmp(&b.name));
    }
    bases
}

/// The AUR writes the package name into `URLPath`, and has the archive only under the base.
fn archive_path(url_path: &str, base: &str) -> String {
    let folder = url_path
        .rfind('/')
        .map_or("", |at| &url_path[..=at]);
    format!("{folder}{base}.tar.gz")
}

/// An approved base that the AUR did not name.
pub(crate) fn from_approval(approval: Approval) -> Waiting {
    Waiting {
        base: approval.base,
        packages: approval
            .packages
            .into_iter()
            .map(|name| Member { name, installed: String::new() })
            .collect(),
        version: approval.version,
        maintainer: approval.maintainer,
        last_modified: approval.last_modified,
        url_path: String::new(),
        stand: Stand::Approved,
    }
}

/// Takes an approval back, unless the installed packages are built from it.
pub fn take_back(config: &Config, base: &str) -> io::Result<()> {
    let store = Store::new(config.state.clone());
    store.take_back(base, |approval| {
        let (conf, local) = crate::read_system(config).map_err(io::Error::other)?;
        Ok(Disk::new(&store, &local, &conf).went_back(approval))
    })
}

/// What is approved and not installed yet, for the time before the first check.
pub fn approved(config: &Config) -> Result<Vec<Waiting>, Error> {
    let approved: Vec<Waiting> = Store::new(config.state.clone())
        .approvals()
        .into_iter()
        .map(from_approval)
        .collect();
    stands(config, &approved)
}

/// Works the stands out again without a request, after an approval or the end of a run.
/// A base that is done is left out. Of two entries for one base the first counts, so after a
/// check with an `aur_error` the kept entries go in front of the ones of its report. Without an
/// entry it does not read the packages.
pub fn stands<'a>(
    config: &Config,
    last: impl IntoIterator<Item = &'a Waiting>,
) -> Result<Vec<Waiting>, Error> {
    let mut last = last.into_iter().peekable();
    if last.peek().is_none() {
        return Ok(Vec::new());
    }
    let (conf, local) = crate::read_system(config)?;
    let store = Store::new(config.state.clone());
    let disk = Disk::new(&store, &local, &conf);
    let mut seen = HashSet::new();
    let mut waiting: Vec<Waiting> = last
        .filter(|waiting| seen.insert(waiting.base.as_str()))
        .filter_map(|waiting| disk.settle(waiting.clone()))
        .collect();
    waiting.sort_unstable_by(|a, b| a.base.cmp(&b.base));
    Ok(waiting)
}
