//! The shell's side of the AUR review: what waits, the approvals, and the run that comes next.

use std::hash::{Hash, Hasher};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use deskshell_notify::Command as NotifyCommand;
use deskshell_pacman::Config;
use deskshell_pacman::review::{Stand, Store, Waiting, take_back};
use deskshell_system::install::{Ended, Kind, Launch, Outcome};
use deskshell_system::{State as SystemState, Updates};
use iced::futures::{Stream, StreamExt, stream};
use iced::{Subscription, Task, window};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use super::install::LIST_TICK;
use super::{Message, Shell, bars, hub};
use crate::aur::desk::Desk;
use crate::aur::step::{self, Step, Watch, Way};
use crate::aur::{Inputs, Request};
use crate::feed::Feed;
use crate::panel::{self, aur_review};
use crate::panels::{Op, Open, Panel};
use crate::services::AurWaits;
use crate::updates::sheet::Plan;

type Waits = watch::Receiver<AurWaits>;

#[derive(Debug)]
pub enum Event {
    /// An update check had an answer.
    Checked,
    /// The system service or a run changed, maybe the official updates, or their age did.
    Counted,
    Read(Option<Read>),
    /// The button in the Hub was pressed. The desk can be older than the counts beside it.
    Update(Option<Read>),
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
    way: Way,
    /// A copy for the open panel, which cannot borrow from the service.
    system: Updates,
    /// There were official updates when they were last known during this run.
    official_waited: bool,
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
            way: Way::default(),
            system: Updates::default(),
            official_waited: false,
        }
    }

    pub(super) fn inputs(&self, official: Option<u32>) -> Inputs<'_> {
        Inputs {
            desk: &self.desk,
            official,
            system: &self.system,
            config: self.config.as_ref(),
            way: &self.way,
        }
    }

    /// `write` and the read after it run on a thread of their own. None without a store, or when
    /// the thread did not end well.
    fn turn<W>(&self, write: W) -> impl Future<Output = Option<Read>> + Send + use<W>
    where
        W: FnOnce(&Config, &Store) -> io::Result<()> + Send + 'static,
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
                    let wrote = write(&config, &Store::new(config.state.clone()));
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
        (
            updates.official,
            updates.counted,
            updates.checking,
        )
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
            if self.contents.aur_review.shows_system() {
                subscriptions.push(
                    iced::time::every(LIST_TICK).map(|_: Instant| Message::Aur(Event::Counted)),
                );
            }
        }
        subscriptions
    }

    pub(super) fn aur_read(&self) -> Task<Message> {
        Task::perform(self.aur.turn(|_, _| Ok(())), |read| {
            Message::Aur(Event::Read(read))
        })
    }

    pub(super) fn aur_event(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Checked => {
                self.aur.checked();
                self.aur_read()
            }
            Event::Counted => {
                self.aur_copy_system();
                self.aur_changed()
            }
            Event::Read(read) => self.aur_take(read),
            Event::Update(read) => Task::batch([self.aur_take(read), self.aur_next()]),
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
                let over =
                    running.is_none() && self.aur.desk.is_empty() && !self.official_left(&ended);
                let close = if over && self.aur_review_open().is_some() {
                    info!("nothing is left to do, the panel closes");
                    self.panel_command(Panel::AurReview, Op::Hide)
                } else {
                    Task::none()
                };
                Task::batch([taken, self.aur_after(&ended), close])
            }
        }
    }

    /// After a cancel they wait too, but the maintainer wants to leave.
    fn official_left(&self, ended: &Ended) -> bool {
        match (ended.kind, ended.outcome) {
            (_, Outcome::Cancelled) | (Kind::Install, Outcome::Done) => false,
            (Kind::Install, Outcome::Failed) => true,
            (Kind::AurBuild | Kind::AurInstall, _) => self.aur.official_waited,
        }
    }

    fn aur_take(&mut self, read: Option<Read>) -> Task<Message> {
        if read.is_some_and(|read| self.aur.take(read)) {
            if step::now(&self.updates.view) == Some(Kind::Install) {
                self.aur.way.decided(&self.aur.desk);
            }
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

    pub(super) fn aur_copy_system(&mut self) {
        if let Some((_, state)) = &self.bar.links().system {
            self.aur
                .system
                .clone_from(&state.borrow().updates);
        }
        if let Some(count) = self.official_updates() {
            self.aur.official_waited = count > 0;
        }
    }

    pub(super) fn aur_review_open(&self) -> Option<Open<window::Id>> {
        self.panels
            .current()
            .copied()
            .filter(|open| open.panel == Panel::AurReview)
    }

    /// Keys that go to another window must not go into a PIN field, and under the lock nobody sees
    /// one.
    fn aur_watch(&self) -> Watch {
        let seen = self
            .aur_review_open()
            .is_some_and(|open| self.keyboard_focus.contains(&open.id));
        if !seen || self.auth.session_locked() {
            Watch::Away
        } else if self.contents.aur_review.shows_run() {
            Watch::Run
        } else {
            Watch::Package
        }
    }

    fn aur_tell_review(&self, message: aur_review::Message) -> Task<Message> {
        match self.aur_review_open() {
            Some(open) => Task::done(Message::Panel(
                open.id,
                panel::Message::AurReview(message),
            )),
            None => Task::none(),
        }
    }

    pub(super) fn aur_request(&mut self, request: Request) -> Task<Message> {
        match request {
            Request::Approve { token, loaded } => {
                info!(base = loaded.waiting.base, digest = %loaded.digest, "an AUR package is approved");
                let write = move |_: &Config, store: &Store| {
                    store.approve(&loaded.approval(), &loaded.files)
                };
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
                        .turn(move |config, _| take_back(config, &base)),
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
            // The button can be older than the last check, because a press and a check can come
            // in the same frame.
            Request::Run(step) if !self.aur_offers(step) => {
                debug!(?step, "it is not the next step any more, dropped");
                self.aur_changed()
            }
            Request::Run(step) => self.aur_run(step),
        }
    }

    /// The failure stays until the runner starts the build. When the Install run has to come first,
    /// its end builds only what does not count as failed.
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
        if entry.needs.tools.is_empty() && self.official_updates() == Some(0) {
            let bases = vec![(base, approval.digest)];
            return self.aur_launch(Launch::AurBuild { bases }, false);
        }
        Task::perform(
            self.aur
                .turn(move |_, store| store.clear_failed(&base)),
            |read| Message::Aur(Event::Again(read)),
        )
    }

    pub(super) fn aur_run(&mut self, step: Step) -> Task<Message> {
        let inputs = self.aur.inputs(self.official_updates());
        match step::launch(step, inputs) {
            Some(launch) => self.aur_launch(launch, false),
            None => {
                debug!(?step, "nothing is left to run");
                Task::none()
            }
        }
    }

    fn aur_launch(&mut self, launch: Launch, follows: bool) -> Task<Message> {
        if self.updates.busy() {
            debug!(?launch, "another run is active, dropped");
            return Task::none();
        }
        info!(?launch, "a run starts");
        self.aur.official_waited = self
            .official_updates()
            .is_some_and(|count| count > 0);
        self.aur
            .way
            .starts(&launch, &self.aur.desk, follows);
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
        Task::perform(self.aur.turn(|_, _| Ok(())), move |read| {
            Message::Aur(Event::Ended { ended, read })
        })
    }

    fn aur_after(&mut self, ended: &Ended) -> Task<Message> {
        let next = step::after(ended, &self.aur.desk, self.aur_watch());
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
            Some(launch) => self.aur_launch(launch, true),
            None => Task::none(),
        }
    }

    /// The button in the Hub.
    pub(super) fn aur_update(&self) -> Task<Message> {
        Task::perform(self.aur.turn(|_, _| Ok(())), |read| {
            Message::Aur(Event::Update(read))
        })
    }

    /// Nothing may start by hand while a run goes on or its end is not followed up.
    fn aur_goes_on(&self) -> bool {
        self.updates.busy() || self.updates.view.gap.is_some()
    }

    fn aur_offers(&self, step: Step) -> bool {
        let inputs = self.aur.inputs(self.official_updates());
        !self.aur_goes_on() && step::next(inputs) == Some(step)
    }

    /// What waits for a review comes before the run.
    fn aur_next(&mut self) -> Task<Message> {
        let waits = self.aur.desk.count(Stand::ToReview) > 0;
        let goes_on = self.aur_goes_on();
        let inputs = self.aur.inputs(self.official_updates());
        match step::next(inputs).filter(|_| !waits && !goes_on) {
            Some(step) => self.aur_start(step),
            None => self.panel_command(Panel::AurReview, Op::Show),
        }
    }

    /// The run starts first, because the panel opens at a run that goes on.
    fn aur_start(&mut self, step: Step) -> Task<Message> {
        let run = self.aur_run(step);
        Task::batch([run, self.panel_command(Panel::AurReview, Op::Show)])
    }

    pub(super) fn aur_start_if_free(&mut self, step: Step) -> Task<Message> {
        if self.aur_goes_on() {
            self.panel_command(Panel::AurReview, Op::Show)
        } else {
            self.aur_start(step)
        }
    }

    /// The button of a notification, which can be older than the last change.
    pub(super) fn aur_action(&mut self, step: Step) -> Task<Message> {
        if self.aur_offers(step) {
            self.aur_start(step)
        } else {
            self.panel_command(Panel::AurReview, Op::Show)
        }
    }
}

#[cfg(test)]
mod tests;
