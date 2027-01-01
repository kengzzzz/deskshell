//! What comes next: the main button of the review, and what follows the end of a run.

use deskshell_notify::Post;
use deskshell_pacman::review::{Digest, Stand};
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
    if inputs
        .official
        .is_some_and(|count| count > 0)
    {
        return Some(Step::Update);
    }
    desk.builds().next()?;
    // A build against old libraries can be broken after the next update.
    let updated = inputs.official == Some(0) && desk.tools().is_empty();
    Some(if updated { Step::Build } else { Step::Update })
}

pub fn label(step: Step, inputs: Inputs<'_>) -> String {
    let desk = inputs.desk;
    let builds = desk.builds().count();
    match step {
        Step::Update if inputs.official != Some(0) && builds == 0 => String::from("Update system"),
        Step::Update if inputs.official != Some(0) => {
            format!("Update system, then build {builds}")
        }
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

/// What one press leads through, from its first run to its last. Empty for a run that was started by
/// a shell before this one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Way {
    pub steps: Vec<(Kind, String)>,
    /// The official updates that its Install run was started for.
    pub system: u32,
    /// The packages of the build and the files that it builds, in the order of the build.
    pub builds: Vec<(String, Digest)>,
}

impl Way {
    pub const NONE: &Self = &Self { steps: Vec::new(), system: 0, builds: Vec::new() };

    /// A run starts. `follows` when it is the next step of the same press.
    pub fn starts(&mut self, launch: &Launch, desk: &Desk, follows: bool) {
        let kind = launch.kind();
        let before = self
            .steps
            .iter()
            .take_while(|(step, _)| follows && *step != kind)
            .count();
        self.steps.truncate(before);
        if before == 0 {
            self.system = 0;
        }
        let builds: Vec<(&Entry, Digest)> = match launch {
            Launch::Install { .. } => desk.builds().collect(),
            Launch::AurBuild { bases } => desk
                .entries
                .iter()
                .filter_map(|entry| {
                    let (_, digest) = bases
                        .iter()
                        .find(|(base, _)| *base == entry.waiting.base)?;
                    Some((entry, *digest))
                })
                .collect(),
            Launch::AurInstall { .. } => Vec::new(),
        };
        if let Launch::Install { total, tools } = launch {
            self.system = *total;
            let only_tools = *total == 0 && !tools.is_empty();
            let label = if only_tools { "Install build tools" } else { "Update system" };
            self.steps
                .push((Kind::Install, label.to_owned()));
        }
        let installs = match launch {
            Launch::AurInstall { total, .. } => *total as usize,
            Launch::Install { .. } | Launch::AurBuild { .. } => packages(&builds),
        };
        self.goes_on(builds, installs);
    }

    /// The Install run goes on, and its end builds what is approved by then.
    pub fn decided(&mut self, desk: &Desk) {
        if matches!(self.steps.first(), Some((Kind::Install, _))) {
            self.steps.truncate(1);
            let builds: Vec<_> = desk.builds().collect();
            let installs = packages(&builds);
            self.goes_on(builds, installs);
        }
    }

    fn goes_on(&mut self, builds: Vec<(&Entry, Digest)>, installs: usize) {
        if !builds.is_empty() {
            self.steps
                .push((Kind::AurBuild, format!("Build {}", builds.len())));
        }
        if installs > 0 {
            self.steps
                .push((Kind::AurInstall, format!("Install {installs}")));
        }
        self.builds = builds
            .into_iter()
            .map(|(entry, digest)| (entry.waiting.base.clone(), digest))
            .collect();
    }
}

fn packages(builds: &[(&Entry, Digest)]) -> usize {
    builds
        .iter()
        .map(|(entry, _)| entry.waiting.packages.len())
        .sum()
}

/// The run that goes on, also in the gap before the next one.
pub fn now(run: &View) -> Option<Kind> {
    if run.active {
        return Some(run.kind);
    }
    match run.gap? {
        // Nothing follows a PIN that was cancelled or an install that failed.
        Gap::Over { kind: Kind::Install | Kind::AurInstall, done: false } => None,
        Gap::Starts(kind) | Gap::Over { kind, .. } => Some(kind),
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
            total: inputs.official.unwrap_or(0),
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

/// What the maintainer looks at when a run ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    /// The review is closed, without the keyboard or under the lock.
    Away,
    /// A package is on the screen. A PIN field in its place would cover what is read.
    Package,
    Run,
}

/// The second PIN is asked for by itself only in place of the run. A run starts only when the unit
/// of the one before is gone, and otherwise the toast offers it.
pub fn after(ended: &Ended, desk: &Desk, watch: Watch) -> Next {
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
            let offered = desk.ready.is_some() && watch != Watch::Away && ended.unit_gone;
            Next {
                step: (offered && watch == Watch::Run).then_some(Step::Install),
                post: toast::built(desk, &ended.job, offered),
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
