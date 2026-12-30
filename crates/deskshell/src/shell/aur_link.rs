//! The shell's side of the AUR review: what waits, the approvals, and the run that comes next.

use std::hash::{Hash, Hasher};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use deskshell_notify::Command as NotifyCommand;
use deskshell_pacman::Config;
use deskshell_pacman::review::{Stand, Store, Waiting};
use deskshell_system::State as SystemState;
use deskshell_system::install::{Ended, Kind, Launch};
use iced::futures::{Stream, StreamExt, stream};
use iced::{Subscription, Task, window};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use super::{Message, Shell, bars, hub};
use crate::aur::desk::Desk;
use crate::aur::step::{self, Step};
use crate::aur::{Inputs, Request};
use crate::feed::Feed;
use crate::panel::{self, aur_review};
use crate::panels::{Op, Panel};
use crate::services::AurWaits;
use crate::updates::sheet::Plan;

type Waits = watch::Receiver<AurWaits>;

#[derive(Debug)]
pub enum Event {
    /// An update check had an answer.
    Checked,
    /// The system service or a run changed, maybe the number of updates.
    Counted,
    Read(Option<Read>),
    Stored {
        token: u64,
        read: Option<Read>,
    },
    /// A failed package that misses a build tool counts as approved again.
    Again(Option<Read>),
    Ended {
        ended: Ended,
        read: Option<Read>,
    },
}

/// The desk after a write, with the number of its turn.
#[derive(Debug)]
pub struct Read {
    turn: u64,
    /// None when the data of pacman cannot be read. The desk before it stays then.
    desk: Option<Desk>,
    wrote: Result<(), String>,
}

pub(super) struct AurLink {
    config: Option<Arc<Config>>,
    waits: Option<Waits>,
    feed: Feed<Waits>,
    /// What the AUR told the panel after the last check.
    heard: Vec<Waiting>,
    /// A read starts after its write, so the desk of a later turn has every earlier write in it.
    turns: Arc<Mutex<u64>>,
    turn: u64,
    pub(super) desk: Desk,
}

impl AurLink {
    pub(super) fn new(config: Option<Arc<Config>>, waits: Option<Waits>) -> Self {
        Self {
            config,
            feed: Feed::new(waits.clone()),
            waits,
            heard: Vec::new(),
            turns: Arc::default(),
            turn: 0,
            desk: Desk::default(),
        }
    }

    pub(super) fn inputs(&self, official: u32) -> Inputs<'_> {
        Inputs { desk: &self.desk, official, config: self.config.as_ref() }
    }

    /// `write` and the read after it run on a thread of their own. None without a store, or when
    /// the thread did not end well.
    fn turn<W>(&self, write: W) -> impl Future<Output = Option<Read>> + Send + use<W>
    where
        W: FnOnce(&Store) -> io::Result<()> + Send + 'static,
    {
        let sources = self
            .config
            .clone()
            .zip(self.waits.clone());
        let turns = Arc::clone(&self.turns);
        let heard = self.heard.clone();
        async move {
            let (config, waits) = sources?;
            let job = move || {
                let (turn, wrote) = {
                    let mut turn = turns
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let wrote = write(&Store::new(config.state.clone()));
                    *turn += 1;
                    (*turn, wrote.map_err(|err| err.to_string()))
                };
                let last = waits.borrow().clone();
                let desk = Desk::read(&config, &heard, last.as_deref())
                    .inspect_err(|err| warn!(%err, "cannot read which AUR packages wait"))
                    .ok();
                Read { turn, desk, wrote }
            };
            deskshell_system::on_thread("aur-desk", job).await
        }
    }

    /// Of two answers for one package the later one counts.
    fn checked(&mut self) {
        let Some(waits) = &self.waits else {
            return;
        };
        let waits = waits.borrow();
        let last = waits.as_deref().unwrap_or_default();
        self.heard.retain(|heard| {
            last.iter()
                .any(|known| known.base == heard.base && known.last_modified < heard.last_modified)
        });
    }

    fn hear(&mut self, waiting: Waiting) {
        self.heard
            .retain(|heard| heard.base != waiting.base);
        self.heard.push(waiting);
    }

    pub(super) fn was_read(&self) -> bool {
        self.turn > 0
    }

    pub(super) fn plan(&self, kind: Kind) -> Plan {
        match kind {
            Kind::AurInstall => Plan::Aur(self.desk.ready.clone()),
            Kind::Install | Kind::AurBuild => Plan::Update(
                self.desk
                    .tools()
                    .into_iter()
                    .cloned()
                    .collect(),
            ),
        }
    }

    /// True when the desk is another one now.
    fn take(&mut self, read: Read) -> bool {
        if read.turn <= self.turn {
            return false;
        }
        self.turn = read.turn;
        let Some(desk) = read.desk else {
            return false;
        };
        let changed = self.desk != desk;
        self.desk = desk;
        changed
    }
}

struct Counts {
    receiver: watch::Receiver<SystemState>,
    surface: window::Id,
}

impl Hash for Counts {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.surface.hash(state);
    }
}

// The answered check is part of it, because the count of before a run is old until the next one.
fn official_changes(counts: &Counts) -> impl Stream<Item = ()> + use<> {
    let read = |receiver: &watch::Receiver<SystemState>| {
        let updates = &receiver.borrow().updates;
        (updates.official, updates.counted)
    };
    let last = read(&counts.receiver);
    stream::unfold(
        (counts.receiver.clone(), last),
        move |(mut receiver, last)| async move {
            loop {
                receiver.changed().await.ok()?;
                let now = read(&receiver);
                if now != last {
                    return Some(((), (receiver, now)));
                }
            }
        },
    )
    .boxed()
}

fn answer(read: Option<&Read>) -> Result<(), String> {
    match read {
        Some(read) => read.wrote.clone(),
        None => Err(String::from("the approvals cannot be reached")),
    }
}

impl Shell {
    pub(super) fn aur_subscriptions(&self) -> Vec<Subscription<Message>> {
        let mut subscriptions = vec![
            Subscription::run_with(self.aur.feed.clone(), bars::units::<AurWaits>)
                .map(|()| Message::Aur(Event::Checked)),
        ];
        if let (Some(open), Some((_, receiver))) = (self.panels.current(), &self.bar.links().system)
            && open.panel == Panel::AurReview
        {
            let counts = Counts { receiver: receiver.clone(), surface: open.id };
            subscriptions.push(
                Subscription::run_with(counts, official_changes)
                    .map(|_| Message::Aur(Event::Counted)),
            );
        }
        subscriptions
    }

    pub(super) fn aur_read(&self) -> Task<Message> {
        Task::perform(self.aur.turn(|_| Ok(())), |read| {
            Message::Aur(Event::Read(read))
        })
    }

    pub(super) fn aur_event(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Checked => {
                self.aur.checked();
                self.aur_read()
            }
            Event::Counted => self.aur_changed(),
            Event::Read(read) => self.aur_take(read),
            Event::Stored { token, read } => {
                let result = answer(read.as_ref());
                if let Err(error) = &result {
                    warn!(error, "an approval was not written");
                }
                let taken = self.aur_take(read);
                Task::batch([
                    taken,
                    self.aur_tell_review(aur_review::Message::Stored { token, result }),
                ])
            }
            Event::Again(read) => {
                let result = answer(read.as_ref());
                let taken = self.aur_take(read);
                match result {
                    Ok(()) => Task::batch([taken, self.aur_run(Step::Update)]),
                    Err(error) => {
                        warn!(error, "the failure of an AUR package stays");
                        taken
                    }
                }
            }
            Event::Ended { mut ended, read } => {
                // Another run can have started since, and then the toast offers the next step.
                let running = self.updates.running();
                ended.unit_gone &= running.is_none();
                self.updates.settle(&ended.run_id);
                let taken = Task::batch([self.aur_take(read), self.aur_changed()]);
                if ended.kind == Kind::Install && running == Some(Kind::AurBuild) {
                    debug!(
                        run_id = ended.run_id,
                        "the build after this run was started by hand"
                    );
                    return taken;
                }
                Task::batch([taken, self.aur_after(&ended)])
            }
        }
    }

    fn aur_take(&mut self, read: Option<Read>) -> Task<Message> {
        if read.is_some_and(|read| self.aur.take(read)) {
            Task::batch([
                self.aur_changed(),
                self.hub_changed(hub::Change::Aur),
                self.updates_sheet_sync(true),
            ])
        } else {
            Task::none()
        }
    }

    pub(super) fn aur_changed(&self) -> Task<Message> {
        self.aur_tell_review(aur_review::Message::Refresh)
    }

    /// Keys that go to another window must not go into a PIN field, and under the lock nobody sees
    /// a sheet.
    fn aur_review_has_keyboard(&self) -> bool {
        !self.auth.session_locked()
            && self
                .panels
                .current()
                .is_some_and(|open| {
                    open.panel == Panel::AurReview && self.keyboard_focus.contains(&open.id)
                })
    }

    fn aur_tell_review(&self, message: aur_review::Message) -> Task<Message> {
        match self.panels.current() {
            Some(open) if open.panel == Panel::AurReview => Task::done(Message::Panel(
                open.id,
                panel::Message::AurReview(message),
            )),
            _ => Task::none(),
        }
    }

    pub(super) fn aur_request(&mut self, request: Request) -> Task<Message> {
        match request {
            Request::Approve { token, loaded } => {
                info!(base = loaded.waiting.base, digest = %loaded.digest, "an AUR package is approved");
                let write = move |store: &Store| store.approve(&loaded.approval(), &loaded.files);
                Task::perform(self.aur.turn(write), move |read| {
                    Message::Aur(Event::Stored { token, read })
                })
            }
            Request::TakeBack { token, base } => {
                info!(
                    base,
                    "the approval of an AUR package is taken back"
                );
                Task::perform(
                    self.aur
                        .turn(move |store| store.take_back(&base)),
                    move |read| Message::Aur(Event::Stored { token, read }),
                )
            }
            Request::BuildAgain(base) => self.aur_build_again(base),
            Request::Heard(waiting) => {
                if let Some(waiting) = waiting {
                    self.aur.hear(*waiting);
                }
                self.aur_read()
            }
            Request::Run(step) if self.updates.view.gap.is_some() => {
                debug!(?step, "another run goes on, dropped");
                Task::none()
            }
            Request::Run(step) => self.aur_run(step),
        }
    }

    /// The failure stays until the runner starts the build. With a missing build tool the Install
    /// run comes first, and its end builds only what does not count as failed.
    fn aur_build_again(&mut self, base: String) -> Task<Message> {
        let desk = &self.aur.desk;
        let failed = desk.entries.iter().find(|entry| {
            entry.waiting.base == base
                && entry.stand() == Stand::Failed
                && step::again_waits(entry, desk, &self.updates.view).is_none()
        });
        let Some((entry, approval)) =
            failed.and_then(|entry| Some((entry, entry.approval.as_ref()?)))
        else {
            debug!(base, "it cannot be built again now");
            return Task::none();
        };
        if entry.needs.tools.is_empty() {
            let bases = vec![(base, approval.digest)];
            return self.aur_launch(Launch::AurBuild { bases });
        }
        Task::perform(
            self.aur
                .turn(move |store| store.clear_failed(&base)),
            |read| Message::Aur(Event::Again(read)),
        )
    }

    pub(super) fn aur_run(&mut self, step: Step) -> Task<Message> {
        let inputs = self.aur.inputs(self.official_updates());
        match step::launch(step, inputs) {
            Some(launch) => self.aur_launch(launch),
            None => {
                debug!(?step, "nothing is left to run");
                Task::none()
            }
        }
    }

    fn aur_launch(&mut self, launch: Launch) -> Task<Message> {
        if self.updates.busy() {
            debug!(?launch, "another run is active, dropped");
            return Task::none();
        }
        info!(?launch, "a run starts");
        self.auth
            .state
            .updates
            .set_plan(self.aur.plan(launch.kind()));
        if !self.updates.launch(launch) {
            warn!("no runner for this run");
        }
        self.aur_changed()
    }

    pub(super) fn aur_ended(&self, ended: Ended) -> Task<Message> {
        Task::perform(self.aur.turn(|_| Ok(())), move |read| {
            Message::Aur(Event::Ended { ended, read })
        })
    }

    fn aur_after(&mut self, ended: &Ended) -> Task<Message> {
        let next = step::after(
            ended,
            &self.aur.desk,
            self.aur_review_has_keyboard(),
        );
        info!(
            run_id = ended.run_id,
            kind = ended.kind.name(),
            outcome = ?ended.outcome,
            unit_gone = ended.unit_gone,
            step = ?next.step,
            "a run ended"
        );
        if let Some(post) = next.post {
            self.send_notify(NotifyCommand::Post(post));
        }
        let inputs = self.aur.inputs(self.official_updates());
        match next
            .step
            .and_then(|step| step::launch(step, inputs))
        {
            Some(launch) => self.aur_launch(launch),
            None => Task::none(),
        }
    }

    /// The button of a notification, which can be older than the last change.
    pub(super) fn aur_action(&mut self, step: Step) -> Task<Message> {
        let ready = match step {
            Step::Install => self.aur.desk.ready.is_some(),
            Step::Update | Step::Build => self.aur.desk.builds().next().is_some(),
        };
        if ready && !self.updates.busy() && self.updates.view.gap.is_none() {
            self.aur_run(step)
        } else {
            self.panel_command(Panel::AurReview, Op::Show)
        }
    }
}

#[cfg(test)]
mod tests;
