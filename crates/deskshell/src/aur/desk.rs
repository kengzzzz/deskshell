//! Every AUR package with something to do and where it stands, read from the disk.

use deskshell_pacman::Config;

use super::review::{
    self, Approval, Digest, Needs, Ready, ReadyPackage, Stand, Store, Tool, Waiting,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub waiting: Waiting,
    pub approval: Option<Approval>,
    /// Of the approved files, so only an approved package has some.
    pub needs: Needs,
    pub error: Option<String>,
}

impl Entry {
    pub fn stand(&self) -> Stand {
        self.waiting.stand
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desk {
    pub entries: Vec<Entry>,
    pub ready: Option<Ready>,
}

impl Desk {
    /// Blocking, for a worker thread.
    pub fn read(config: &Config, store: &Store, waiting: &[Waiting]) -> Self {
        // The install run refuses a result with a base that was approved again or taken back.
        let ready = store.ready().filter(|ready| {
            !ready.bases.is_empty()
                && ready.bases.iter().all(|built| {
                    store
                        .approval(&built.base)
                        .is_some_and(|approval| approval.digest == built.digest)
                })
        });
        let entries = waiting
            .iter()
            .filter_map(|waiting| {
                let stand = match review::stand(store, waiting)? {
                    Stand::Ready if ready.is_none() => Stand::Approved,
                    stand => stand,
                };
                let approval = store.approval(&waiting.base);
                let needs = approval
                    .as_ref()
                    .map(|approval| review::needs(config, store, approval))
                    .unwrap_or_default();
                let error = (stand == Stand::Failed)
                    .then(|| store.failed(&waiting.base))
                    .flatten()
                    .map(|failure| failure.error);
                let waiting = Waiting { stand, ..waiting.clone() };
                Some(Entry { waiting, approval, needs, error })
            })
            .collect();
        Self { entries, ready }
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
    pub fn builds(&self) -> impl Iterator<Item = (&Entry, &Digest)> {
        self.entries
            .iter()
            .filter(|entry| entry.stand() == Stand::Approved && !entry.needs.blocks())
            .filter_map(|entry| Some((entry, &entry.approval.as_ref()?.digest)))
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
        self.ready
            .iter()
            .flat_map(Ready::packages)
    }
}
