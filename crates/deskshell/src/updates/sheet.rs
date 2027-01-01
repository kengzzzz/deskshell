//! What the updates auth sheet reads, from the install job's state.

use std::fmt::Write as _;
use std::time::SystemTime;

use deskshell_auth::touch::{TouchState, fido_waiting};
use deskshell_pacman::review::{Ready, Tool};
use deskshell_system::Updates;
use deskshell_system::install::{self, AuthStage, Kind};
use deskshell_ui::Theme;
use tokio::sync::mpsc;
use tracing::debug;

use super::list::List;
use crate::aur::desk;
use crate::aur::step::tool_names;
use crate::auth::{Outcome, Source, Stage, Text, UpdatesSheet};

pub fn source(job: &install::State, fido_waiting: bool) -> Source {
    Source {
        visible: job.auth_visible(),
        stage: match job.auth_stage(fido_waiting) {
            AuthStage::Idle => Stage::Idle,
            AuthStage::Pin => Stage::Pin,
            AuthStage::Checking => Stage::Checking,
            AuthStage::Touch => Stage::Touch,
        },
        failed: job.auth_failed(),
        queued: job.queued,
        can_cancel: job.can_stop(),
    }
}

/// What a run was launched with. The sheet shows it and nothing newer, because the run does it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// The official updates and these build tools.
    Update(Vec<Tool>),
    /// None when the result of the build cannot be read.
    Aur(Option<Ready>),
}

impl Plan {
    fn is_for(&self, kind: Kind) -> bool {
        match self {
            Self::Update(_) => kind != Kind::AurInstall,
            Self::Aur(_) => kind == Kind::AurInstall,
        }
    }
}

fn common(what: &str, to: &str, out: &mut Text) {
    out.title.clear();
    let _ = write!(out.title, "Install {what}");
    "pacman · root".clone_into(&mut out.subtitle);
    "Check the PIN and touch the key when it blinks. Repeated failures lock sudo."
        .clone_into(&mut out.failed_subtitle);
    out.touch_text.clear();
    let _ = write!(
        out.touch_text,
        "PIN sent. Tap the key's contact when it blinks to {to}."
    );
}

/// `count` is None while nobody knows it.
pub fn text(count: Option<u32>, tools: &[Tool], out: &mut Text) {
    let packages = if count == Some(1) { "package" } else { "packages" };
    let updates = match count {
        None => String::from("updates"),
        Some(1) => String::from("1 update"),
        Some(count) => format!("{count} updates"),
    };
    if tools.is_empty() {
        out.final_step = "Update";
        match count {
            None | Some(0) => common("updates", "update the system", out),
            Some(count) => common(
                &updates,
                &format!("update {count} {packages}"),
                out,
            ),
        }
        return;
    }
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    let names = tool_names(&names);
    let (what, step) = if count == Some(0) {
        (names, "Install")
    } else {
        (format!("{updates} and {names}"), "Update")
    };
    common(&what, &format!("install {what}"), out);
    out.final_step = step;
}

pub fn aur_text(count: usize, out: &mut Text) {
    let packages = if count == 1 { "package" } else { "packages" };
    let what = format!("{count} AUR {packages}");
    common(&what, &format!("install {what}"), out);
    out.final_step = "Install";
}

/// The PIN answers the prompt `shown` showed, and a cancel names its run. The PIN's buffer moves
/// into the command, which clears it on drop.
pub fn command(outcome: Outcome, shown: &install::State) -> install::Command {
    match outcome {
        Outcome::Submit(pin) => {
            install::Command::submit(install::Pin::new(pin.into_string()), shown)
        }
        Outcome::Cancel => install::Command::cancel(shown),
    }
}

#[derive(Debug)]
pub struct Link {
    commands: Option<mpsc::UnboundedSender<install::Command>>,
    job: install::State,
    plan: Option<Plan>,
    /// The plan is a guess from before the first read of the disk.
    guess: bool,
    count: Option<u32>,
    text: Text,
    list: List,
}

impl Default for Link {
    fn default() -> Self {
        let mut link = Self {
            commands: None,
            job: install::State::default(),
            plan: None,
            guess: false,
            count: None,
            text: Text::default(),
            list: List::default(),
        };
        link.write_text();
        link
    }
}

impl Link {
    pub fn connected(&self) -> bool {
        self.commands.is_some()
    }

    pub fn connect(&mut self, commands: mpsc::UnboundedSender<install::Command>) {
        self.commands = Some(commands);
    }

    pub fn job(&self) -> &install::State {
        &self.job
    }

    pub fn set_job(&mut self, job: &install::State) -> bool {
        if self.job == *job {
            return false;
        }
        self.job.clone_from(job);
        true
    }

    /// Of the run that starts now.
    pub fn set_plan(&mut self, plan: Plan) {
        self.plan = Some(plan);
        self.guess = false;
        self.write_text();
    }

    /// Of a run that was started by a shell before this one.
    pub fn adopt_plan(&mut self, plan: Plan, read: bool) {
        self.set_plan(plan);
        self.guess = !read;
    }

    /// The run was started by a shell before this one, so its plan has to be read from the disk.
    pub fn wants_plan(&self) -> Option<Kind> {
        let kind = self.job.job.kind;
        let known = self
            .plan
            .as_ref()
            .is_some_and(|plan| plan.is_for(kind));
        (!known || self.guess).then_some(kind)
    }

    /// `known` is false when `updates` are from before the last run, or no check has found any yet.
    pub fn set_updates(&mut self, updates: &Updates, known: bool, now: SystemTime) {
        self.count = known.then_some(updates.official);
        self.write_text();
        match &self.plan {
            Some(Plan::Aur(ready)) => self.list.sync_ready(ready.as_ref()),
            Some(Plan::Update(tools)) => self
                .list
                .sync(updates, known, tools, now),
            None => self.list.sync(updates, known, &[], now),
        }
    }

    fn write_text(&mut self) {
        match &self.plan {
            Some(Plan::Aur(ready)) => {
                let count = ready
                    .as_ref()
                    .map_or(0, |ready| desk::packages(ready).count());
                let total = usize::try_from(self.job.total()).unwrap_or(0);
                aur_text(
                    if count == 0 { total } else { count },
                    &mut self.text,
                );
            }
            Some(Plan::Update(tools)) => text(self.count, tools, &mut self.text),
            None => text(self.count, &[], &mut self.text),
        }
    }

    pub fn text(&self) -> &Text {
        &self.text
    }

    #[cfg(test)]
    pub fn list(&self) -> &List {
        &self.list
    }

    pub fn visible(&self) -> bool {
        self.job.auth_visible()
    }

    pub fn source(&self, touch: &TouchState) -> Source {
        source(&self.job, fido_waiting(touch, true))
    }

    pub fn sheet<'a>(&'a self, touch: &TouchState, view: Option<&'a Theme>) -> UpdatesSheet<'a> {
        UpdatesSheet {
            source: self.source(touch),
            text: &self.text,
            has_details: true,
            details: view.map(|theme| self.list.view(theme)),
        }
    }

    pub fn outcome(&mut self, outcome: Outcome) {
        let command = command(outcome, &self.job);
        match &self.commands {
            Some(commands) => {
                let _ = commands.send(command);
            }
            None => debug!(
                ?command,
                "no update install in this shell, dropped"
            ),
        }
    }
}
