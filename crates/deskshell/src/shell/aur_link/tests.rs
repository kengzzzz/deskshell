//! The approvals and the runs through a whole shell, on a made-up PC where the test is the runner.

use std::path::PathBuf;
use std::time::Instant;

use deskshell_notify::{Post, State as NotifyState};
use deskshell_pacman::review::{Digest, Failure, Files, Loaded, Ready, SrcInfo, Stand, needs};
use deskshell_system::install::{self, Command, Effect, Job, Notice, Outcome, PamStage, Phase};
use deskshell_ui::focus_grab;
use iced_exwlshell::reexport::KeyboardInteractivity;
use iced_test::runtime::Action;
use iced_test::runtime::task::into_stream;
use tokio::sync::mpsc;

use super::*;
use crate::aur::tests::pc::{Pc, files, files_with};
use crate::aur::tests::waiting;
use crate::aur::toast;
use crate::shell::NotifyLink;
use crate::shell::tests::{known_output, one_output_with, open};
use crate::updates::{self, Gap};

const TOOL: &str = "\tmakedepends = example-cc\n";

#[derive(Debug, PartialEq)]
enum Seen {
    /// The answer to a press in the review.
    Told(u64, bool),
    Sheet(KeyboardInteractivity),
}

struct Rig {
    pc: Pc,
    shell: Shell,
    waits: watch::Sender<AurWaits>,
    counts: watch::Sender<SystemState>,
    job: watch::Sender<install::State>,
    commands: mpsc::UnboundedReceiver<Command>,
    notify: mpsc::UnboundedReceiver<NotifyCommand>,
    /// How many runs the runner took. The last one has this number.
    runs: u32,
    /// How often the review was told to look again.
    refreshed: u32,
}

fn found(bases: &[&str]) -> AurWaits {
    Some(
        bases
            .iter()
            .copied()
            .map(waiting)
            .collect(),
    )
}

impl Rig {
    /// The last check found these packages and 12 official updates.
    async fn new(bases: &[&str]) -> Self {
        let mut rig = Self::start(Pc::with(bases), found(bases));
        rig.read().await;
        rig
    }

    /// A shell that starts now. It has not read the approvals yet.
    fn start(pc: Pc, found: AurWaits) -> Self {
        let mut state = SystemState::default();
        state.updates.ready = true;
        state.updates.official = 12;
        state.updates.counted = Some(Instant::now());
        let (counts, receiver) = watch::channel(state);
        let (waits, waiting_now) = watch::channel(found);
        let (posts, notify) = mpsc::unbounded_channel();
        let mut boot = known_output();
        boot.bar.system = Some((mpsc::unbounded_channel().0, receiver));
        boot.bar.pacman = Some(Arc::new(pc.config.clone()));
        boot.bar.aur = Some(waiting_now);
        boot.notify = Some(NotifyLink {
            commands: posts,
            state: watch::channel(NotifyState::default()).1,
            effects: mpsc::unbounded_channel().1,
        });
        let (mut shell, _) = one_output_with(boot);
        let (sender, commands) = mpsc::unbounded_channel();
        let (job, install) = watch::channel(install::State::default());
        shell.updates = updates::Link::with_channels(sender, install);
        Self { pc, shell, waits, counts, job, commands, notify, runs: 0, refreshed: 0 }
    }

    async fn read(&mut self) {
        let task = self.shell.aur_read();
        self.settle(task).await;
    }

    /// Runs a task and what follows from it to the end.
    async fn settle(&mut self, task: Task<Message>) -> Vec<Seen> {
        let mut seen = Vec::new();
        let mut tasks = vec![task];
        while let Some(task) = tasks.pop() {
            let Some(mut stream) = into_stream(task) else {
                continue;
            };
            while let Some(action) = stream.next().await {
                let Action::Output(message) = action else {
                    continue;
                };
                match message {
                    Message::NewLayerShell { settings, id } => {
                        if self.shell.auth.surface_of(id).is_some() {
                            seen.push(Seen::Sheet(settings.keyboard_interactivity));
                        }
                        tasks.push(
                            self.shell
                                .update(Message::MarginSent(id)),
                        );
                    }
                    Message::KeyboardInteractivityChange { id, .. } => {
                        tasks.push(
                            self.shell
                                .update(Message::MarginSent(id)),
                        );
                    }
                    Message::MarginChange { .. }
                    | Message::LayoutChange { .. }
                    | Message::RemoveWindow(_) => {}
                    message => {
                        if matches!(
                            message,
                            Message::Panel(
                                _,
                                panel::Message::AurReview(aur_review::Message::Refresh)
                            )
                        ) {
                            self.refreshed += 1;
                        }
                        if let Message::Panel(
                            _,
                            panel::Message::AurReview(aur_review::Message::Stored {
                                token,
                                result,
                            }),
                        ) = &message
                        {
                            seen.push(Seen::Told(*token, result.is_ok()));
                        }
                        tasks.push(self.shell.update(message));
                    }
                }
            }
        }
        seen
    }

    async fn request(&mut self, request: Request) -> Vec<Seen> {
        let task = self.shell.aur_request(request);
        self.settle(task).await
    }

    fn stand(&self, base: &str) -> Option<Stand> {
        self.shell
            .aur
            .desk
            .entries
            .iter()
            .find(|entry| entry.waiting.base == base)
            .map(|entry| entry.stand())
    }

    /// What the shell started. The runner takes it and works on it.
    async fn started(&mut self) -> Option<Launch> {
        let mut launches = self.starts();
        assert!(launches.len() < 2, "{launches:?}");
        let launch = launches.pop()?;
        self.runs += 1;
        let run_id = self.runs.to_string();
        self.job.send_replace(install::State {
            run_id: run_id.clone(),
            unit_active: true,
            job: Job {
                id: Some(run_id),
                kind: launch.kind(),
                phase: Some(Phase::Running),
                ..Job::default()
            },
            ..install::State::default()
        });
        self.changed().await;
        Some(launch)
    }

    async fn changed(&mut self) -> Vec<Seen> {
        let task = self
            .shell
            .updates_event(updates::Event::Changed);
        self.settle(task).await
    }

    async fn effects(&mut self, effects: Vec<Effect>) -> Vec<Seen> {
        let task = self
            .shell
            .updates_event(updates::Event::Effects(effects));
        self.settle(task).await
    }

    /// The runner says that the run is over, and `job` is what it says about it. Its unit is still
    /// there.
    async fn over(&mut self, outcome: Outcome, job: &Job) {
        self.job.send_modify(|state| {
            let phase = match outcome {
                Outcome::Done => Phase::Done,
                Outcome::Failed => Phase::Failed,
                Outcome::Cancelled => Phase::Cancelled,
            };
            state.job = Job { id: state.job.id.clone(), phase: Some(phase), ..job.clone() };
            state.unit_active = false;
            state.ended = Some(Instant::now());
        });
        self.changed().await;
    }

    async fn ended(&mut self, outcome: Outcome, unit_gone: bool, job: Job) -> Vec<Seen> {
        self.over(outcome, &job).await;
        let run_id = self.job.borrow().run_id.clone();
        let kind = job.kind;
        let ended = Ended { run_id, kind, outcome, unit_gone, job: Box::new(job) };
        self.effects(vec![Effect::RefreshUpdates, Effect::Ended(ended)])
            .await
    }

    async fn done(&mut self, kind: Kind) -> Vec<Seen> {
        self.ended(
            Outcome::Done,
            true,
            Job { kind, ..Job::default() },
        )
        .await
    }

    fn posts(&mut self) -> Vec<Post> {
        std::iter::from_fn(|| self.notify.try_recv().ok())
            .filter_map(|command| match command {
                NotifyCommand::Post(post) => Some(post),
                _ => None,
            })
            .collect()
    }

    fn starts(&mut self) -> Vec<Launch> {
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .filter_map(|command| match command {
                Command::Start(launch) => Some(launch),
                _ => None,
            })
            .collect()
    }

    fn button(&self) -> Option<Step> {
        step::next(
            self.shell
                .aur
                .inputs(self.shell.official_updates()),
        )
    }

    /// The review opens and gets the keyboard, as a panel does.
    fn open_review(&mut self) -> window::Id {
        let id = open(&mut self.shell, Panel::AurReview);
        self.keyboard(id, true);
        id
    }

    fn keyboard(&mut self, id: window::Id, has: bool) {
        let _ = self
            .shell
            .update(Message::KeyboardFocus(id, has));
    }

    async fn lock(&mut self, locked: bool) {
        let event = focus_grab::Event::LockChanged(locked);
        let task = self.shell.update(Message::Grab(event));
        self.settle(task).await;
    }

    /// The build of one approved package that the review started is done.
    async fn built(&mut self) -> Ready {
        let ready = self.pc.build(&["example-tool"]);
        self.done(Kind::AurBuild).await;
        ready
    }

    fn open_panel(&self) -> Option<Panel> {
        self.shell
            .panels
            .current()
            .map(|open| open.panel)
    }

    /// The run asks for its PIN.
    async fn asks_for_a_pin(&mut self) -> Vec<Seen> {
        self.job.send_modify(|state| {
            state.job.phase = Some(Phase::Auth);
            state.pam_stage = PamStage::Pin;
            state.auth_attempt = Some(1);
        });
        self.changed().await
    }

    fn sheet(&self) -> &updates::sheet::Link {
        &self.shell.auth.state.updates
    }
}

/// These files of a package, as the panel has them on the screen.
fn loaded(pc: &Pc, base: &str, files: Files) -> Arc<Loaded> {
    let srcinfo = SrcInfo::of(&files, &pc.config.machine).unwrap();
    let needs = needs(&pc.config, &srcinfo, &[base.to_owned()]);
    Arc::new(Loaded::new(
        waiting(base),
        files,
        srcinfo,
        None,
        needs,
        5_000,
    ))
}

fn build(base: &str, digest: Digest) -> Launch {
    Launch::AurBuild { bases: vec![(base.to_owned(), digest)] }
}

fn actions(post: &Post) -> Vec<&str> {
    post.actions
        .iter()
        .map(|(key, _)| key.as_str())
        .collect()
}

#[tokio::test]
async fn an_approval_is_on_the_disk_before_the_panel_hears_of_it() {
    let mut rig = Rig::new(&["example-tool"]).await;
    assert_eq!(rig.stand("example-tool"), Some(Stand::ToReview));
    rig.open_review();

    let loaded = loaded(&rig.pc, "example-tool", files("example-tool"));
    let request = Request::Approve { token: 7, loaded: Arc::clone(&loaded) };
    assert_eq!(rig.request(request).await, [Seen::Told(7, true)]);
    let stored = rig
        .pc
        .store
        .approval("example-tool")
        .unwrap();
    assert_eq!(
        stored.digest, loaded.digest,
        "the files that were on the screen"
    );
    assert_eq!(stored.packages, ["example-tool"]);
    assert_eq!(rig.stand("example-tool"), Some(Stand::Approved));

    let request = Request::TakeBack { token: 8, base: String::from("example-tool") };
    assert_eq!(rig.request(request).await, [Seen::Told(8, true)]);
    assert_eq!(rig.pc.store.approval("example-tool"), None);
    assert_eq!(rig.stand("example-tool"), Some(Stand::ToReview));
    assert_eq!(
        rig.starts(),
        [],
        "an approval alone starts nothing"
    );
}

#[tokio::test]
async fn a_press_is_answered_without_a_store() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.open_review();
    rig.shell.aur.config = None;
    let loaded = loaded(&rig.pc, "example-tool", files("example-tool"));
    let request = Request::Approve { token: 7, loaded };
    assert_eq!(rig.request(request).await, [Seen::Told(7, false)]);
}

#[tokio::test]
async fn an_older_read_never_replaces_a_newer_one() {
    let mut rig = Rig::new(&["example-tool"]).await;
    let older = rig.shell.aur.turn(|_| Ok(())).await;
    rig.pc.approve("example-tool");
    let newer = rig.shell.aur.turn(|_| Ok(())).await;
    for read in [newer, older] {
        let task = rig.shell.aur_event(Event::Read(read));
        rig.settle(task).await;
    }
    assert_eq!(rig.stand("example-tool"), Some(Stand::Approved));
}

#[tokio::test]
async fn a_read_that_fails_keeps_the_desk() {
    let mut rig = Rig::new(&["example-tool"]).await;
    std::fs::remove_file(&rig.pc.config.conf).unwrap();
    rig.read().await;
    assert_eq!(rig.stand("example-tool"), Some(Stand::ToReview));
}

#[tokio::test]
async fn a_new_check_reaches_the_desk() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc
        .installed("example-lib", "2.4.1-1");
    rig.waits
        .send_replace(found(&["example-tool", "example-lib"]));
    let task = rig.shell.aur_event(Event::Checked);
    rig.settle(task).await;
    assert_eq!(rig.stand("example-lib"), Some(Stand::ToReview));
}

#[tokio::test]
async fn what_the_panel_hears_counts_until_a_check_knows_it_too() {
    let mut rig = Rig::new(&["example-tool"]).await;
    let version = |rig: &Rig| {
        rig.shell.aur.desk.entries[0]
            .waiting
            .version
            .clone()
    };
    let later = |version: &str, last_modified| Waiting {
        version: version.to_owned(),
        last_modified,
        ..waiting("example-tool")
    };
    rig.request(Request::Heard(Some(Box::new(later(
        "2.6.0-1", 3_000,
    )))))
    .await;
    assert_eq!(version(&rig), "2.6.0-1");
    for (last, wanted) in
        [(later("2.5.5-1", 2_000), "2.6.0-1"), (later("2.7.0-1", 4_000), "2.7.0-1")]
    {
        rig.waits
            .send_replace(Some([last].into()));
        let task = rig.shell.aur_event(Event::Checked);
        rig.settle(task).await;
        assert_eq!(version(&rig), wanted);
    }
    assert_eq!(rig.shell.aur.heard, []);
    rig.pc
        .installed("example-tool", "2.7.0-1");
    rig.request(Request::Heard(None)).await;
    assert_eq!(rig.stand("example-tool"), None);
}

/// From the approval to the empty list. The test does what the runner does on the disk.
#[tokio::test]
async fn one_press_leads_through_the_whole_update() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.official(&["example-cc"]);
    rig.open_review();
    let loaded = loaded(
        &rig.pc,
        "example-tool",
        files_with("example-tool", TOOL),
    );
    let digest = loaded.digest;
    rig.request(Request::Approve { token: 1, loaded })
        .await;
    assert_eq!(rig.button(), Some(Step::Update));

    rig.request(Request::Run(Step::Update))
        .await;
    assert_eq!(
        rig.started().await,
        Some(Launch::Install { total: 12, tools: vec![String::from("example-cc")] })
    );
    assert_eq!(
        rig.asks_for_a_pin().await,
        [Seen::Sheet(KeyboardInteractivity::Exclusive)]
    );
    assert_eq!(rig.sheet().list().highlights().count(), 1);

    rig.pc.installed("example-cc", "3.0-1");
    rig.done(Kind::Install).await;
    assert_eq!(
        rig.started().await,
        Some(build("example-tool", digest))
    );

    let ready = rig.pc.build(&["example-tool"]);
    rig.done(Kind::AurBuild).await;
    assert_eq!(
        rig.started().await,
        Some(Launch::AurInstall { id: ready.id(), total: 1 })
    );
    assert_eq!(rig.posts(), [], "the sheet says it");
    assert_eq!(
        rig.asks_for_a_pin().await,
        [Seen::Sheet(KeyboardInteractivity::Exclusive)],
        "it takes the keyboard over from the review"
    );
    assert!(rig.shell.auth_has_keyboard());
    assert_eq!(rig.open_panel(), Some(Panel::AurReview));
    assert_eq!(rig.sheet().text().title, "Install 1 AUR package");
    assert_eq!(
        rig.sheet()
            .list()
            .highlights()
            .collect::<Vec<_>>(),
        [("2.4.1 → ", "2.", "5.0")],
        "what ready.json says"
    );

    rig.pc
        .installed("example-tool", "2.5.0-1");
    rig.pc
        .store
        .set_installed("example-tool", &digest)
        .unwrap();
    rig.pc.store.drop_ready().unwrap();
    let job = Job { kind: Kind::AurInstall, done: Some(1), ..Job::default() };
    rig.ended(Outcome::Done, true, job)
        .await;
    assert!(rig.shell.aur.desk.is_empty());
    assert_eq!(rig.button(), None);
    assert_eq!(rig.starts(), []);
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].summary, "1 AUR package updated");
}

#[tokio::test]
async fn a_shell_that_starts_between_two_runs_takes_the_next_step_once() {
    let pc = Pc::with(&["example-tool"]);
    pc.approve("example-tool");
    let mut rig = Rig::start(pc, None);
    rig.done(Kind::Install).await;
    let digest = files("example-tool").digest();
    assert_eq!(
        rig.started().await,
        Some(build("example-tool", digest)),
        "no check has answered yet"
    );
    rig.waits
        .send_replace(found(&["example-tool"]));
    let task = rig.shell.aur_event(Event::Checked);
    rig.settle(task).await;
    assert_eq!(rig.starts(), []);

    // The next shell starts between the build and the second PIN.
    let pc = Pc::with(&["example-tool"]);
    pc.approve("example-tool");
    pc.build(&["example-tool"]);
    let mut rig = Rig::start(pc, None);
    rig.done(Kind::AurBuild).await;
    assert_eq!(rig.starts(), [], "the review is closed");
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::INSTALL]);
}

#[tokio::test]
async fn a_shell_that_starts_during_the_second_pin_shows_what_it_installs() {
    let pc = Pc::with(&["example-tool"]);
    pc.approve("example-tool");
    pc.build(&["example-tool"]);
    let mut rig = Rig::start(pc, None);
    rig.job.send_modify(|state| {
        state.run_id = String::from("1");
        state.unit_active = true;
        state.job = Job {
            id: Some(String::from("1")),
            kind: Kind::AurInstall,
            total: Some(1),
            ..Job::default()
        };
    });
    rig.asks_for_a_pin().await;
    assert_eq!(rig.sheet().text().title, "Install 1 AUR package");
    assert_eq!(rig.sheet().list().highlights().count(), 0);
    rig.read().await;
    assert_eq!(rig.sheet().list().highlights().count(), 1);
    rig.pc
        .store
        .take_back("example-tool")
        .unwrap();
    rig.read().await;
    assert_eq!(
        rig.sheet().list().highlights().count(),
        1,
        "the run was started with it"
    );
}

#[tokio::test]
async fn a_failed_build_starts_again_only_by_its_button() {
    let mut rig = Rig::new(&["example-tool", "example-lib"]).await;
    for base in ["example-tool", "example-lib"] {
        rig.pc.approve(base);
    }
    rig.read().await;
    rig.request(Request::Run(Step::Build))
        .await;
    rig.started().await.unwrap();
    let digest = files("example-lib").digest();
    let failure = Failure { digest, error: String::from("cc") };
    rig.pc
        .store
        .set_failed("example-lib", &failure)
        .unwrap();
    rig.pc
        .store
        .take_back("example-tool")
        .unwrap();
    let log = PathBuf::from("/logs/aur-build-example-lib.log");
    let job = Job {
        kind: Kind::AurBuild,
        error: String::from("cc"),
        failed: vec![String::from("example-lib")],
        log: Some(log.clone()),
        ..Job::default()
    };
    rig.ended(Outcome::Failed, true, job)
        .await;
    assert_eq!(rig.stand("example-lib"), Some(Stand::Failed));
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::log_key(&log)]);
    rig.done(Kind::Install).await;
    assert_eq!(rig.starts(), []);
    assert_eq!(rig.button(), None);

    let request = Request::BuildAgain(String::from("example-lib"));
    rig.request(request).await;
    assert_eq!(
        rig.started().await,
        Some(build("example-lib", digest))
    );
    assert_eq!(
        rig.stand("example-lib"),
        Some(Stand::Failed),
        "its build has not started yet"
    );
    rig.pc
        .store
        .clear_failed("example-lib")
        .unwrap();
    rig.job
        .send_modify(|state| state.job.item = Some(String::from("example-lib")));
    rig.changed().await;
    assert_eq!(rig.stand("example-lib"), Some(Stand::Approved));
}

#[tokio::test]
async fn a_failed_build_does_not_replace_a_result_that_waits() {
    let mut rig = Rig::new(&["example-tool", "example-lib"]).await;
    for base in ["example-tool", "example-lib"] {
        rig.pc.approve(base);
    }
    rig.pc.build(&["example-tool"]);
    let failure = Failure { digest: files("example-lib").digest(), error: String::from("cc") };
    rig.pc
        .store
        .set_failed("example-lib", &failure)
        .unwrap();
    rig.read().await;
    assert_eq!(rig.button(), Some(Step::Install));

    let again = || Request::BuildAgain(String::from("example-lib"));
    rig.request(again()).await;
    assert_eq!(rig.starts(), []);
    assert_eq!(rig.stand("example-tool"), Some(Stand::Ready));
    assert_eq!(rig.stand("example-lib"), Some(Stand::Failed));

    rig.pc
        .installed("example-tool", "2.5.0-1");
    rig.pc.store.drop_ready().unwrap();
    rig.read().await;
    rig.job
        .send_modify(|job| job.launching = true);
    rig.changed().await;
    rig.request(again()).await;
    assert_eq!(rig.starts(), [], "another run is active");
    rig.job
        .send_modify(|job| job.launching = false);
    rig.changed().await;
    for _ in 0..2 {
        rig.request(again()).await;
    }
    let digest = files("example-lib").digest();
    assert_eq!(
        rig.starts(),
        [build("example-lib", digest)],
        "two presses start one build"
    );
    rig.read().await;
    assert_eq!(rig.stand("example-lib"), Some(Stand::Failed));
}

#[tokio::test]
async fn a_failed_build_starts_with_its_missing_tool() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.official(&["example-cc"]);
    let loaded = loaded(
        &rig.pc,
        "example-tool",
        files_with("example-tool", TOOL),
    );
    let digest = loaded.digest;
    let failure = Failure { digest, error: String::from("cc") };
    rig.request(Request::Approve { token: 1, loaded })
        .await;
    let again = || Request::BuildAgain(String::from("example-tool"));
    rig.request(again()).await;
    assert_eq!(rig.starts(), [], "it has not failed");
    rig.pc
        .store
        .set_failed("example-tool", &failure)
        .unwrap();
    rig.read().await;
    assert_eq!(rig.stand("example-tool"), Some(Stand::Failed));

    rig.request(again()).await;
    assert_eq!(
        rig.started().await,
        Some(Launch::Install { total: 12, tools: vec![String::from("example-cc")] })
    );
    rig.pc.installed("example-cc", "3.0-1");
    rig.done(Kind::Install).await;
    assert_eq!(rig.starts(), [build("example-tool", digest)]);
}

#[tokio::test]
async fn a_stopped_build_starts_again_after_the_next_update() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    rig.open_review();
    rig.request(Request::Run(Step::Build))
        .await;
    rig.started().await.unwrap();
    let job = Job { kind: Kind::AurBuild, ..Job::default() };
    rig.ended(Outcome::Cancelled, true, job)
        .await;
    rig.read().await;
    assert_eq!(rig.starts(), []);
    assert_eq!(rig.posts(), [], "the maintainer stopped it");
    assert_eq!(rig.stand("example-tool"), Some(Stand::Approved));
    assert_eq!(rig.button(), Some(Step::Build));

    rig.done(Kind::Install).await;
    let digest = files("example-tool").digest();
    assert_eq!(rig.starts(), [build("example-tool", digest)]);
}

#[tokio::test]
async fn files_that_are_approved_during_a_build_wait_for_the_next_one() {
    let mut rig = Rig::new(&["example-tool", "example-lib"]).await;
    for base in ["example-tool", "example-lib"] {
        rig.pc.approve(base);
    }
    rig.read().await;
    rig.open_review();
    rig.request(Request::Run(Step::Build))
        .await;
    rig.started().await.unwrap();

    let newer = loaded(
        &rig.pc,
        "example-tool",
        files_with("example-tool", "\turl = https://example.org\n"),
    );
    let digest = newer.digest;
    rig.request(Request::Approve { token: 1, loaded: newer })
        .await;
    assert_eq!(rig.starts(), [], "a build runs");

    let ready = rig.pc.build(&["example-lib"]);
    let job = Job {
        kind: Kind::AurBuild,
        done: Some(1),
        error: String::from("example-tool was approved again or taken back during its build"),
        failed: vec![String::from("example-tool")],
        ..Job::default()
    };
    rig.ended(Outcome::Done, true, job)
        .await;
    assert_eq!(
        rig.started().await,
        Some(Launch::AurInstall { id: ready.id(), total: 1 }),
        "the other package goes on"
    );
    assert_eq!(rig.stand("example-tool"), Some(Stand::Approved));
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].summary, "example-tool did not build");
    assert_eq!(actions(&posts[0]), [""; 0], "it has no log");

    rig.pc
        .installed("example-lib", "2.5.0-1");
    rig.pc.store.drop_ready().unwrap();
    let job = Job { kind: Kind::AurInstall, done: Some(1), ..Job::default() };
    rig.ended(Outcome::Done, true, job)
        .await;
    assert_eq!(rig.starts(), []);
    rig.request(Request::Run(Step::Build))
        .await;
    assert_eq!(rig.starts(), [build("example-tool", digest)]);
}

#[tokio::test]
async fn a_run_that_cannot_start_is_told() {
    let mut rig = Rig::new(&["example-tool"]).await;
    for (kind, summary) in [
        (Kind::AurBuild, "Couldn't start the AUR build"),
        (Kind::AurInstall, "Couldn't start the AUR install"),
    ] {
        rig.effects(vec![Effect::Notify(Notice::start_failed(kind))])
            .await;
        let posts = rig.posts();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].summary, summary);
    }
}

#[tokio::test]
async fn a_closed_review_gets_a_toast_and_no_sheet() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    rig.request(Request::Run(Step::Build))
        .await;
    rig.started().await.unwrap();
    let ready = rig.pc.build(&["example-tool"]);
    rig.done(Kind::AurBuild).await;
    assert_eq!(rig.starts(), []);
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::INSTALL]);

    let task = rig.shell.updates_action(toast::INSTALL);
    rig.settle(task).await;
    assert_eq!(
        rig.started().await,
        Some(Launch::AurInstall { id: ready.id(), total: 1 })
    );
    assert_eq!(
        rig.asks_for_a_pin().await,
        [Seen::Sheet(KeyboardInteractivity::Exclusive)]
    );
}

/// The review is open with the keyboard, and it started a build.
async fn building() -> (Rig, window::Id) {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    let review = rig.open_review();
    rig.request(Request::Run(Step::Build))
        .await;
    rig.started().await.unwrap();
    (rig, review)
}

/// The toast offers the install, and nothing else happens.
fn assert_offered_once(rig: &mut Rig) {
    assert_eq!(rig.starts(), []);
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::INSTALL]);
}

#[tokio::test]
async fn a_review_without_the_keyboard_gets_a_toast_and_no_sheet() {
    let (mut rig, review) = building().await;
    rig.keyboard(review, false);
    rig.built().await;
    assert_offered_once(&mut rig);
    rig.keyboard(review, true);
    rig.read().await;
    assert_eq!(
        rig.starts(),
        [],
        "a click on the review is no press"
    );
    assert_eq!(rig.posts(), []);
}

#[tokio::test]
async fn no_sheet_opens_by_itself_under_the_lock() {
    let (mut rig, _) = building().await;
    rig.lock(true).await;
    rig.built().await;
    assert_offered_once(&mut rig);
    rig.lock(false).await;
    rig.read().await;
    assert_eq!(rig.starts(), [], "the toast says it already");
    assert_eq!(rig.posts(), []);

    let (mut rig, _) = building().await;
    rig.lock(true).await;
    rig.lock(false).await;
    let ready = rig.built().await;
    assert_eq!(
        rig.starts(),
        [Launch::AurInstall { id: ready.id(), total: 1 }],
        "the lock ended before the build"
    );
    assert_eq!(rig.posts(), []);
}

#[tokio::test]
async fn nothing_starts_until_the_unit_of_the_run_before_is_gone() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    rig.request(Request::Run(Step::Update))
        .await;
    rig.started().await.unwrap();
    rig.ended(Outcome::Done, false, Job::default())
        .await;
    assert_eq!(rig.starts(), []);
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::BUILD]);
}

#[tokio::test]
async fn a_run_that_started_in_between_leaves_the_next_step_to_the_toast() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.pc.build(&["example-tool"]);
    rig.read().await;
    rig.open_review();
    rig.job
        .send_modify(|job| job.launching = true);
    let job = Box::new(Job { kind: Kind::AurBuild, ..Job::default() });
    let ended = Ended {
        run_id: String::from("1"),
        kind: Kind::AurBuild,
        outcome: Outcome::Done,
        unit_gone: true,
        job,
    };
    rig.effects(vec![Effect::Ended(ended)])
        .await;
    assert_eq!(rig.starts(), []);
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::INSTALL]);
}

#[tokio::test]
async fn a_build_that_was_started_by_hand_needs_no_toast() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    let ended = || Ended {
        run_id: String::from("1"),
        kind: Kind::Install,
        outcome: Outcome::Done,
        unit_gone: true,
        job: Box::default(),
    };
    rig.request(Request::Run(Step::Build))
        .await;
    rig.effects(vec![Effect::Ended(ended())])
        .await;
    assert_eq!(
        rig.posts(),
        [],
        "the job has not answered the start"
    );
    assert!(rig.started().await.is_some());
    rig.effects(vec![Effect::Ended(ended())])
        .await;
    assert_eq!(rig.posts(), []);
    assert_eq!(rig.starts(), []);

    rig.job
        .send_modify(|state| state.job.kind = Kind::Install);
    rig.effects(vec![Effect::Ended(ended())])
        .await;
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::BUILD]);
}

#[tokio::test]
async fn a_failed_or_stopped_update_builds_nothing() {
    for outcome in [Outcome::Failed, Outcome::Cancelled] {
        let mut rig = Rig::new(&["example-tool"]).await;
        rig.pc.approve("example-tool");
        rig.read().await;
        rig.request(Request::Run(Step::Update))
            .await;
        rig.started().await.unwrap();
        rig.ended(outcome, true, Job::default())
            .await;
        assert_eq!(rig.starts(), [], "{outcome:?}");
        assert_eq!(
            rig.posts(),
            [],
            "{outcome:?}: the update has its own toast"
        );
    }
}

#[tokio::test]
async fn no_run_starts_beside_another() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    rig.job
        .send_modify(|job| job.launching = true);
    for step in [Step::Update, Step::Build] {
        rig.request(Request::Run(step)).await;
    }
    assert_eq!(rig.starts(), []);
}

#[tokio::test]
async fn the_button_of_an_old_toast_opens_the_review() {
    for key in [toast::REVIEW, toast::BUILD, toast::INSTALL] {
        let mut rig = Rig::new(&["example-tool"]).await;
        let task = rig.shell.updates_action(key);
        rig.settle(task).await;
        assert_eq!(rig.starts(), [], "{key}");
        assert_eq!(rig.open_panel(), Some(Panel::AurReview), "{key}");
    }
}

#[tokio::test]
async fn the_first_sheet_names_the_missing_build_tools() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.official(&["example-cc"]);
    rig.pc
        .approve_with("example-tool", TOOL);
    rig.counts
        .send_modify(|state| state.updates.official = 0);
    rig.read().await;
    rig.request(Request::Run(Step::Update))
        .await;
    assert_eq!(
        rig.started().await,
        Some(Launch::Install { total: 0, tools: vec![String::from("example-cc")] })
    );
    rig.asks_for_a_pin().await;
    let title = &rig.sheet().text().title;
    assert!(title.contains("example-cc"), "{title}");
}

/// Until the shell has taken the next step, a press does not take it too.
#[tokio::test]
async fn nothing_starts_by_hand_between_two_runs() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    rig.open_review();
    rig.request(Request::Run(Step::Update))
        .await;
    rig.started().await.unwrap();

    let gap = |rig: &Rig| rig.shell.updates.view.gap;
    assert_eq!(gap(&rig), None);
    rig.over(Outcome::Done, &Job::default())
        .await;
    assert_eq!(
        gap(&rig),
        Some(Gap::Over { kind: Kind::Install, done: true })
    );
    for step in [Step::Update, Step::Build] {
        rig.request(Request::Run(step)).await;
        assert_eq!(rig.starts(), [], "{step:?}");
    }
    let task = rig.shell.updates_action(toast::BUILD);
    rig.settle(task).await;
    assert_eq!(rig.starts(), []);

    rig.done(Kind::Install).await;
    let digest = files("example-tool").digest();
    assert_eq!(gap(&rig), Some(Gap::Starts(Kind::AurBuild)));
    let touch = rig
        .shell
        .updates
        .set_touch(Default::default());
    assert!(!touch, "a touch is no answer to the start");
    assert_eq!(gap(&rig), Some(Gap::Starts(Kind::AurBuild)));
    rig.request(Request::Run(Step::Build))
        .await;
    assert_eq!(
        rig.started().await,
        Some(build("example-tool", digest))
    );
    assert_eq!(gap(&rig), None);
    let ready = rig.pc.build(&["example-tool"]);
    let job = Job { kind: Kind::AurBuild, ..Job::default() };
    rig.over(Outcome::Done, &job).await;
    rig.read().await;
    rig.request(Request::Run(Step::Install))
        .await;
    assert_eq!(rig.starts(), []);
    rig.done(Kind::AurBuild).await;
    assert_eq!(
        rig.starts(),
        [Launch::AurInstall { id: ready.id(), total: 1 }]
    );
}

#[tokio::test]
async fn the_button_comes_back_when_nothing_follows_a_run() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.pc.approve("example-tool");
    rig.read().await;
    rig.open_review();
    for (outcome, kind) in [
        (Outcome::Cancelled, Kind::Install),
        (Outcome::Failed, Kind::Install),
        (Outcome::Cancelled, Kind::AurBuild),
    ] {
        rig.request(Request::Run(Step::Update))
            .await;
        assert!(
            rig.started().await.is_some(),
            "{outcome:?} {kind:?}"
        );
        let job = Job { kind, ..Job::default() };
        rig.ended(outcome, true, job).await;
        assert_eq!(rig.shell.updates.view.gap, None);
    }

    // A run whose start failed has no end.
    rig.request(Request::Run(Step::Build))
        .await;
    assert_eq!(rig.starts().len(), 1);
    rig.job
        .send_replace(install::State { run_id: String::from("9"), ..install::State::default() });
    rig.changed().await;
    assert_eq!(rig.shell.updates.view.gap, None);
    assert!(rig.button().is_some());
}

#[tokio::test]
async fn a_late_end_of_an_earlier_run_does_not_bring_the_last_one_back() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.open_review();
    let ended = |run_id: &str| Ended {
        run_id: run_id.to_owned(),
        kind: Kind::Install,
        outcome: Outcome::Done,
        unit_gone: true,
        job: Box::default(),
    };
    rig.job
        .send_modify(|state| state.run_id = String::from("2"));
    rig.over(Outcome::Done, &Job::default())
        .await;
    let refreshed = rig.refreshed;
    for run in ["2", "1"] {
        let event = Event::Ended { ended: ended(run), read: None };
        let task = rig.shell.aur_event(event);
        rig.settle(task).await;
        assert_eq!(rig.shell.updates.view.gap, None, "{run}");
    }
    assert_eq!(rig.refreshed, refreshed + 2);

    rig.request(Request::Run(Step::Update))
        .await;
    assert_eq!(rig.refreshed, refreshed + 3);
}
