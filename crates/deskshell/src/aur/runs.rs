//! Stand-in for the run types of `deskshell_system::install`, until they are merged.

use deskshell_system::install::Command;

use super::review::Digest;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Install,
    AurBuild,
    AurInstall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    Install { total: u32, tools: Vec<String> },
    AurBuild { bases: Vec<(String, Digest)> },
    AurInstall { id: Digest, total: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub run_id: String,
    pub kind: Kind,
    pub outcome: Outcome,
    pub unit_gone: bool,
}

/// The new fields of `Job`. Until the runner fills them, they come from the launch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Run {
    pub kind: Kind,
    pub item: Option<String>,
    pub index: u32,
    pub count: u32,
}

impl Launch {
    pub fn run(&self) -> Run {
        match self {
            Self::Install { .. } => Run::default(),
            Self::AurBuild { bases } => Run {
                kind: Kind::AurBuild,
                item: bases
                    .first()
                    .map(|(base, _)| base.clone()),
                index: 1,
                count: u32::try_from(bases.len()).unwrap_or(u32::MAX),
            },
            Self::AurInstall { .. } => Run { kind: Kind::AurInstall, ..Run::default() },
        }
    }

    /// None for a run that the runner does not know yet.
    pub fn command(&self) -> Option<Command> {
        match self {
            Self::Install { total, .. } => Some(Command::Start { total: *total }),
            Self::AurBuild { .. } | Self::AurInstall { .. } => None,
        }
    }
}
