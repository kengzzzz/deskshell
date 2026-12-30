//! The shell's side of the AUR review: what waits, the approvals, and the run that comes next.

use std::hash::{Hash, Hasher};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use deskshell_notify::Command as NotifyCommand;
use deskshell_pacman::Config;
use deskshell_system::State as SystemState;
use iced::futures::{Stream, StreamExt, stream};
use iced::{Subscription, Task, window};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use super::{Message, Shell, bars, hub};
use crate::aur::desk::Desk;
use crate::aur::review::{Approval, Loaded, Store, Waiting};
use crate::aur::runs::{Ended, Kind, Launch};
use crate::aur::step::{self, Said, Step};
use crate::aur::{Inputs, Request};
use crate::feed::Feed;
use crate::panel::{self, aur_review};
use crate::panels::{Op, Panel};
use crate::updates::sheet::Plan;

type Waits = watch::Receiver<Arc<[Waiting]>>;

#[derive(Debug)]
pub enum Event {
    /// An update check ended.
    Checked,
    /// The system service or a run changed, maybe the number of updates.
    Counted,
    Read(Option<Read>),
    Stored {
        token: u64,
        read: Option<Read>,
    },
    /// The failure of `base` is forgotten.
    Again {
        token: u64,
        base: String,
        read: Option<Read>,
    },
    Ended {
        ended: Ended,
        done: i64,
        error: String,
        read: Option<Read>,
    },
}

/// The desk after a write, with the number of its turn.
#[derive(Debug)]
pub struct Read {
    turn: u64,
    desk: Desk,
    wrote: Result<(), String>,
}

pub(super) struct AurLink {
    config: Option<Arc<Config>>,
    store: Option<Arc<Store>>,
    waits: Option<Waits>,
    feed: Feed<Waits>,
    /// Writes and reads take turns, so a later desk has every earlier write in it.
    turns: Arc<Mutex<u64>>,
    turn: u64,
    pub(super) desk: Desk,
    /// The last run that this shell started.
    pub(super) launched: Option<Launch>,
}

impl AurLink {
    pub(super) fn new(config: Option<Arc<Config>>, waits: Option<Waits>) -> Self {
        Self {
            store: config
                .is_some()
                .then(|| Arc::new(Store::new(PathBuf::new()))),
            config,
            feed: Feed::new(waits.clone()),
            waits,
            turns: Arc::default(),
            turn: 0,
            desk: Desk::default(),
            launched: None,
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
            .zip(self.store.clone())
            .zip(self.waits.clone());
        let turns = Arc::clone(&self.turns);
        async move {
            let ((config, store), waits) = sources?;
            let job = move || {
                let mut turn = turns
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let wrote = write(&store).map_err(|err| err.to_string());
                let waiting = Arc::clone(&waits.borrow());
                let desk = Desk::read(&config, &store, &waiting);
                *turn += 1;
                Read { turn: *turn, desk, wrote }
            };
            deskshell_system::on_thread("aur-desk", job).await
        }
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
        let changed = self.desk != read.desk;
        self.desk = read.desk;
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

fn approval_of(loaded: &Loaded) -> Approval {
    let waiting = &loaded.waiting;
    Approval {
        base: waiting.base.clone(),
        digest: loaded.digest.clone(),
        version: loaded.srcinfo.version.clone(),
        packages: waiting
            .packages
            .iter()
            .map(|member| member.name.clone())
            .collect(),
        maintainer: waiting.maintainer.clone(),
        last_modified: waiting.last_modified,
        time: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64),
    }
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
            Subscription::run_with(
                self.aur.feed.clone(),
                bars::units::<Arc<[Waiting]>>,
            )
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
            Event::Checked => self.aur_read(),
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
            Event::Again { token, base, read } => {
                let result = answer(read.as_ref());
                let cleared = result.is_ok();
                let taken = self.aur_take(read);
                let told = self.aur_tell_review(aur_review::Message::Stored { token, result });
                let build = if cleared { self.aur_build_again(&base) } else { Task::none() };
                Task::batch([taken, told, build])
            }
            Event::Ended { mut ended, done, error, read } => {
                // Another run can have started since, and then the toast offers the next step.
                ended.unit_gone &= !self.updates.busy();
                let taken = self.aur_take(read);
                Task::batch([taken, self.aur_after(&ended, done, &error)])
            }
        }
    }

    fn aur_take(&mut self, read: Option<Read>) -> Task<Message> {
        if read.is_some_and(|read| self.aur.take(read)) {
            Task::batch([self.aur_changed(), self.hub_changed(hub::Change::Aur)])
        } else {
            Task::none()
        }
    }

    pub(super) fn aur_changed(&self) -> Task<Message> {
        self.aur_tell_review(aur_review::Message::Refresh)
    }

    fn aur_review_open(&self) -> bool {
        self.panels
            .current()
            .is_some_and(|open| open.panel == Panel::AurReview)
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
                let write =
                    move |store: &Store| store.approve(&approval_of(&loaded), &loaded.files);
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
            Request::BuildAgain { token, base } => {
                let failed = base.clone();
                Task::perform(
                    self.aur
                        .turn(move |store| store.clear_failed(&failed)),
                    move |read| Message::Aur(Event::Again { token, base, read }),
                )
            }
            Request::Run(step) => self.aur_run(step),
        }
    }

    /// Starts nothing beside another run, or while a result waits for its PIN, because the end of
    /// the build would replace it.
    fn aur_build_again(&mut self, base: &str) -> Task<Message> {
        let build = self
            .aur
            .desk
            .builds()
            .find(|(entry, _)| entry.waiting.base == base)
            .filter(|(entry, _)| entry.needs.tools.is_empty())
            .map(|(_, digest)| Launch::AurBuild { bases: vec![(base.to_owned(), digest.clone())] });
        match build {
            Some(launch) if self.aur.desk.ready.is_none() => self.aur_launch(launch, false),
            _ => Task::none(),
        }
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

    /// `by_itself` is a run that nobody pressed a button for, so its PIN sheet waits for a click.
    pub(super) fn aur_launch(&mut self, launch: Launch, by_itself: bool) -> Task<Message> {
        if self.updates.busy() {
            debug!(?launch, "another run is active, dropped");
            return Task::none();
        }
        info!(?launch, by_itself, "a run starts");
        let run = launch.run();
        let kind = run.kind;
        self.auth
            .state
            .updates
            .set_plan(self.aur.plan(kind));
        self.auth
            .sheet_waits(by_itself && kind == Kind::AurInstall);
        if !self
            .updates
            .launch(run, launch.command())
        {
            warn!(?launch, "no runner for this run");
        }
        self.aur.launched = Some(launch);
        Task::none()
    }

    /// What the last run said is read now, because the next run replaces it.
    pub(super) fn aur_ended(&self, ended: Ended) -> Task<Message> {
        let (done, error) = self.updates.last_words();
        Task::perform(self.aur.turn(|_| Ok(())), move |read| {
            Message::Aur(Event::Ended { ended, done, error, read })
        })
    }

    fn aur_after(&mut self, ended: &Ended, done: i64, error: &str) -> Task<Message> {
        let built = match &self.aur.launched {
            Some(Launch::AurBuild { bases }) => Some(bases.as_slice()),
            _ => None,
        };
        let next = step::after(
            ended,
            Said { done, error, built },
            &self.aur.desk,
            self.aur_review_open(),
        );
        info!(?ended, step = ?next.step, "a run ended");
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

    /// The button of a notification, which can be older than the last change.
    pub(super) fn aur_action(&mut self, step: Step) -> Task<Message> {
        let ready = match step {
            Step::Install => self.aur.desk.ready.is_some(),
            Step::Update | Step::Build => self.aur.desk.builds().next().is_some(),
        };
        if ready && !self.updates.busy() {
            self.aur_run(step)
        } else {
            self.panel_command(Panel::AurReview, Op::Show)
        }
    }
}

#[cfg(test)]
mod tests;
