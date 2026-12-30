//! What comes next: the main button of the review, and what follows the end of a run.

use deskshell_notify::Post;

use super::desk::Desk;
use super::review::{Digest, Stand};
use super::runs::{Ended, Kind, Launch, Outcome};
use super::{Inputs, toast};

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
            let bases: Vec<(String, Digest)> = desk
                .builds()
                .map(|(entry, digest)| (entry.waiting.base.clone(), digest.clone()))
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

/// What the ended run said of itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct Said<'a> {
    pub done: i64,
    pub error: &'a str,
    /// The bases of a build run, when this shell started it.
    pub built: Option<&'a [(String, Digest)]>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Next {
    pub step: Option<Step>,
    pub post: Option<Post>,
}

/// The second PIN sheet opens by itself only over the open review. A run starts only when the unit
/// of the one before is gone, and otherwise the toast offers it.
pub fn after(ended: &Ended, said: Said<'_>, desk: &Desk, review_open: bool) -> Next {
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
            let failed: Vec<_> = desk
                .entries
                .iter()
                .filter(|entry| entry.stand() == Stand::Failed)
                .filter(|entry| {
                    said.built.is_none_or(|built| {
                        built
                            .iter()
                            .any(|(base, _)| *base == entry.waiting.base)
                    })
                })
                .collect();
            let opens = desk.ready.is_some() && review_open && ended.unit_gone;
            Next {
                step: opens.then_some(Step::Install),
                post: toast::built(desk, &failed, said.error, opens),
            }
        }
        (Kind::AurInstall, Outcome::Done) => {
            Next { step: None, post: Some(toast::installed(said.done)) }
        }
        (Kind::AurInstall, Outcome::Failed) => {
            Next { step: None, post: Some(toast::not_installed(desk, said.error)) }
        }
    }
}
