//! AUR updates in the shell: what waits, what comes next, and the notifications.

pub mod desk;
pub mod step;
pub mod toast;

use std::sync::Arc;

use deskshell_pacman::review::{Loaded, Waiting};
use deskshell_system::Updates;

use self::desk::Desk;
use self::step::{Step, Way};

/// What the panel reads.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub desk: &'a Desk,
    /// None while no check has counted them.
    pub official: Option<u32>,
    /// The last update check, for the list of the official updates.
    pub system: &'a Updates,
    pub config: Option<&'a Arc<deskshell_pacman::Config>>,
    pub way: &'a Way,
}

/// What a surface asks the shell for. A step is the one its button showed.
#[derive(Clone, PartialEq, Eq)]
pub enum Request {
    Approve {
        token: u64,
        loaded: Arc<Loaded>,
    },
    TakeBack {
        token: u64,
        base: String,
    },
    /// The failed package of this name.
    BuildAgain(String),
    /// The panel asked the AUR, and the package is not what the list says. `None` when nothing is
    /// left to do for it.
    Heard(Option<Box<Waiting>>),
    Run(Step),
}

// Written by hand, because the files of a package are up to 4 MiB.
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Approve { token, loaded } => {
                write!(
                    f,
                    "Approve({token}, {}, {})",
                    loaded.waiting.base, loaded.digest
                )
            }
            Self::TakeBack { token, base } => write!(f, "TakeBack({token}, {base})"),
            Self::BuildAgain(base) => write!(f, "BuildAgain({base})"),
            Self::Heard(waiting) => write!(f, "Heard({waiting:?})"),
            Self::Run(step) => write!(f, "Run({step:?})"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
