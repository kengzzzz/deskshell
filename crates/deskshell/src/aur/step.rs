//! What comes next: the main button of the review, and what follows the end of a run.

use deskshell_notify::Post;
use deskshell_pacman::review::Stand;
use deskshell_system::install::{Ended, Kind, Launch, Outcome};

use super::desk::{Desk, Entry};
use super::{Inputs, toast};
use crate::updates::{Gap, View};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The Install run, for official updates or missing build tools. Its end starts the build.
    Update,
    Build,
    Install,
}

pub fn next(inputs: Inputs<'_>) -> Option<Step> {
    let desk = inputs.desk;
    if desk.ready.is_some() {
        return Some(Step::Install);
    }
    desk.builds().next()?;
    Some(if inputs.official > 0 || !desk.tools().is_empty() { Step::Update } else { Step::Build })
}

pub fn label(step: Step, inputs: Inputs<'_>) -> String {
    let desk = inputs.desk;
    let builds = desk.builds().count();
    match step {
        Step::Update if inputs.official > 0 => format!("Update system, then build {builds}"),
        Step::Update => {
            let names: Vec<&str> = desk
                .tools()
                .into_iter()
                .map(|tool| tool.name.as_str())
                .collect();
            format!(
                "Install {}, then build {builds}",
                tool_names(&names)
            )
        }
        Step::Build => format!("Build and install {builds}"),
        Step::Install => format!("Install {}", desk.ready_packages().count()),
    }
}

/// For the time from the end of a run to the first word of the next one. Nothing starts by hand then.
pub fn between(run: &View, desk: &Desk) -> Option<&'static str> {
    Some(match run.gap? {
        Gap::Starts(Kind::Install) => "Starting the update",
        Gap::Starts(Kind::AurBuild) => "Starting the build",
        Gap::Starts(Kind::AurInstall) => "Starting the install",
        Gap::Over { kind: Kind::Install, done: true } if desk.builds().next().is_some() => {
            "Starting the build"
        }
        Gap::Over { kind: Kind::Install, .. } => "Finishing the update",
        Gap::Over { kind: Kind::AurBuild, .. } => "Finishing the build",
        Gap::Over { kind: Kind::AurInstall, .. } => "Finishing the install",
    })
}

/// Why there is no next step.
pub fn idle(desk: &Desk) -> &'static str {
    let starts = |entry: &Entry| entry.stand() == Stand::Failed && !entry.needs.blocks();
    if desk.entries.iter().any(starts) {
        "Build again starts a failed package"
    } else if desk
        .entries
        .iter()
        .any(|entry| entry.stand() != Stand::ToReview)
    {
        "An approved package cannot be built yet"
    } else {
        "Nothing is approved to build yet"
    }
}

/// Why a failed package cannot be built again now. The end of a build replaces a result that waits
/// for its PIN.
pub fn again_waits(entry: &Entry, desk: &Desk, run: &View) -> Option<&'static str> {
    if run.active || run.gap.is_some() {
        Some("Another run is active")
    } else if desk.ready.is_some() {
        Some("Install the ready packages first")
    } else if entry.needs.blocks() {
        Some("It is not built while something is missing")
    } else {
        None
    }
}

/// Two names at most, so the text fits on a button and in the title of a sheet.
pub fn tool_names(names: &[&str]) -> String {
    match names {
        [only] => (*only).to_owned(),
        [first, second] => format!("{first} and {second}"),
        _ => format!("{} build tools", names.len()),
    }
}

/// None when the step has nothing to run any more.
pub fn launch(step: Step, inputs: Inputs<'_>) -> Option<Launch> {
    let desk = inputs.desk;
    match step {
        Step::Update => Some(Launch::Install {
            total: inputs.official,
            tools: desk
                .tools()
                .into_iter()
                .map(|tool| tool.name.clone())
                .collect(),
        }),
        Step::Build => {
            let bases: Vec<_> = desk
                .builds()
                .map(|(entry, digest)| (entry.waiting.base.clone(), digest))
                .collect();
            (!bases.is_empty()).then_some(Launch::AurBuild { bases })
        }
        Step::Install => {
            let id = desk.ready.as_ref()?.id();
            let total = u32::try_from(desk.ready_packages().count()).unwrap_or(u32::MAX);
            Some(Launch::AurInstall { id, total })
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Next {
    pub step: Option<Step>,
    pub post: Option<Post>,
}

/// The second PIN sheet opens by itself only when the review has the keyboard. A run starts only
/// when the unit of the one before is gone, and otherwise the toast offers it.
pub fn after(ended: &Ended, desk: &Desk, review_has_keyboard: bool) -> Next {
    match (ended.kind, ended.outcome) {
        (_, Outcome::Cancelled) | (Kind::Install, Outcome::Failed) => Next::default(),
        (Kind::Install, Outcome::Done) => {
            let builds = desk.builds().count();
            if builds == 0 {
                Next::default()
            } else if ended.unit_gone {
                Next { step: Some(Step::Build), post: None }
            } else {
                Next { step: None, post: Some(toast::not_built(builds)) }
            }
        }
        (Kind::AurBuild, Outcome::Done | Outcome::Failed) => {
            let opens = desk.ready.is_some() && review_has_keyboard && ended.unit_gone;
            Next {
                step: opens.then_some(Step::Install),
                post: toast::built(desk, &ended.job, opens),
            }
        }
        (Kind::AurInstall, Outcome::Done) => {
            Next { step: None, post: Some(toast::installed(&ended.job)) }
        }
        (Kind::AurInstall, Outcome::Failed) => {
            Next { step: None, post: Some(toast::not_installed(&ended.job)) }
        }
    }
}
