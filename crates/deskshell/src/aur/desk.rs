//! Every AUR package with something to do and where it stands, read from the disk.

use deskshell_pacman::review::{
    self, Approval, Digest, Needs, Ready, ReadyPackage, SrcInfo, Stand, Store, Tool, Waiting,
};
use deskshell_pacman::{Config, Error};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub waiting: Waiting,
    pub approval: Option<Approval>,
    /// Of the approved files, for a package that is still to build.
    pub needs: Needs,
    pub error: Option<String>,
}

impl Entry {
    pub fn stand(&self) -> Stand {
        self.waiting.stand
    }

    fn read(config: &Config, store: &Store, waiting: Waiting) -> Self {
        let approval = store.approval(&waiting.base);
        let to_build = matches!(waiting.stand, Stand::Approved | Stand::Failed);
        let needs = approval
            .as_ref()
            .filter(|_| to_build)
            .map(|approval| needs_of(config, store, approval))
            .unwrap_or_default();
        let error = (waiting.stand == Stand::Failed)
            .then(|| store.failed(&waiting.base))
            .flatten()
            .map(|failure| failure.error);
        Self { waiting, approval, needs, error }
    }
}

fn needs_of(config: &Config, store: &Store, approval: &Approval) -> Needs {
    let srcinfo = store
        .files(&approval.base, &approval.digest)
        .map_err(|err| err.to_string())
        .and_then(|files| SrcInfo::of(&files, &config.machine));
    match srcinfo {
        Ok(srcinfo) => review::needs(config, &srcinfo, &approval.packages),
        Err(error) => Needs { unknown: Some(error), ..Needs::default() },
    }
}

pub fn packages(ready: &Ready) -> impl Iterator<Item = &ReadyPackage> {
    ready
        .bases
        .iter()
        .flat_map(|base| &base.packages)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desk {
    pub entries: Vec<Entry>,
    pub ready: Option<Ready>,
}

impl Desk {
    /// `last` is what the last check found, and before the first one the approvals count alone.
    /// `heard` is newer than it. Blocking, for a worker thread.
    pub fn read(
        config: &Config,
        heard: &[Waiting],
        last: Option<&[Waiting]>,
    ) -> Result<Self, Error> {
        let store = Store::new(config.state.clone());
        let waiting = match last {
            Some(last) => review::stands(config, heard.iter().chain(last))?,
            None => review::approved(config)?,
        };
        // The install run refuses the whole result when one approval in it changed.
        let ready = store.ready().filter(|ready| {
            !ready.bases.is_empty()
                && ready.bases.iter().all(|built| {
                    waiting
                        .iter()
                        .any(|waiting| waiting.base == built.base && waiting.stand == Stand::Ready)
                })
        });
        let entries = waiting
            .into_iter()
            .map(|mut waiting| {
                if waiting.stand == Stand::Ready && ready.is_none() {
                    waiting.stand = Stand::Approved;
                }
                Entry::read(config, &store, waiting)
            })
            .collect();
        Ok(Self { entries, ready })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.ready.is_none()
    }

    pub fn count(&self, stand: Stand) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.stand() == stand)
            .count()
    }

    /// The next build run takes these. A missing build tool holds none back.
    pub fn builds(&self) -> impl Iterator<Item = (&Entry, Digest)> {
        self.entries
            .iter()
            .filter(|entry| entry.stand() == Stand::Approved && !entry.needs.blocks())
            .filter_map(|entry| Some((entry, entry.approval.as_ref()?.digest)))
    }

    /// The missing build tools of the next build run, each once.
    pub fn tools(&self) -> Vec<&Tool> {
        let mut tools: Vec<&Tool> = Vec::new();
        for (entry, _) in self.builds() {
            for tool in &entry.needs.tools {
                if !tools
                    .iter()
                    .any(|known| known.name == tool.name)
                {
                    tools.push(tool);
                }
            }
        }
        tools
    }

    pub fn ready_packages(&self) -> impl Iterator<Item = &ReadyPackage> {
        self.ready.iter().flat_map(packages)
    }
}
