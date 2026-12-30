//! The approvals and the runs through a whole shell, with a made-up store and no runner.

use std::time::Instant;

use deskshell_notify::{Post, State as NotifyState};
use deskshell_system::install::{self, Job, PamStage, Phase};
use iced_exwlshell::reexport::KeyboardInteractivity;
use iced_test::runtime::Action;
use iced_test::runtime::task::into_stream;
use tokio::sync::mpsc;

use super::*;
use crate::aur::review::{Failure, Needs, SrcInfo, Stand, Tool};
use crate::aur::runs::Outcome;
use crate::aur::tests::{approval, config, files, ready, waiting};
use crate::aur::toast;
use crate::shell::NotifyLink;
use crate::shell::tests::{known_output, one_output_with, open};
use crate::updates;

#[derive(Debug, PartialEq)]
enum Seen {
    /// The answer to a press in the review.
    Told(u64, bool),
    Sheet(KeyboardInteractivity),
    Keyboard(KeyboardInteractivity),
}

struct Rig {
    shell: Shell,
    store: Arc<Store>,
    waits: watch::Sender<Arc<[Waiting]>>,
    counts: watch::Sender<SystemState>,
    job: watch::Sender<install::State>,
    commands: mpsc::UnboundedReceiver<install::Command>,
    notify: mpsc::UnboundedReceiver<NotifyCommand>,
    sheet: Option<window::Id>,
}

impl Rig {
    /// The last check found these packages and 12 official updates.
    async fn new(bases: &[&str]) -> Self {
        let mut state = SystemState::default();
        state.updates.ready = true;
        state.updates.official = 12;
        state.updates.counted = Some(Instant::now());
        let (counts, receiver) = watch::channel(state);
        let (waits, waiting_now) = watch::channel(
            bases
                .iter()
                .copied()
                .map(waiting)
                .collect::<Arc<[_]>>(),
        );
        let (posts, notify) = mpsc::unbounded_channel();
        let mut boot = known_output();
        boot.bar.system = Some((mpsc::unbounded_channel().0, receiver));
        boot.bar.pacman = Some(Arc::new(config()));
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
        let store = shell.aur.store.clone().unwrap();
        let mut rig = Self { shell, store, waits, counts, job, commands, notify, sheet: None };
        rig.read().await;
        rig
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
                            self.sheet = Some(id);
                        }
                        tasks.push(
                            self.shell
                                .update(Message::MarginSent(id)),
                        );
                    }
                    Message::KeyboardInteractivityChange { id, keyboard_interactivity } => {
                        seen.push(Seen::Keyboard(keyboard_interactivity));
                        tasks.push(
                            self.shell
                                .update(Message::MarginSent(id)),
                        );
                    }
                    Message::MarginChange { .. }
                    | Message::LayoutChange { .. }
                    | Message::RemoveWindow(_) => {}
                    message => {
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

    fn approve(&self, base: &str) {
        self.store
            .approve(&approval(base), &files(base))
            .unwrap();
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

    async fn ended(&mut self, kind: Kind, outcome: Outcome, unit_gone: bool) -> Vec<Seen> {
        let task = self
            .shell
            .updates_event(updates::Event::Changed);
        self.settle(task).await;
        let ended = Ended { run_id: String::from("1"), kind, outcome, unit_gone };
        let task = self
            .shell
            .updates_event(updates::Event::Ended(ended));
        self.settle(task).await
    }

    fn posts(&mut self) -> Vec<Post> {
        std::iter::from_fn(|| self.notify.try_recv().ok())
            .filter_map(|command| match command {
                NotifyCommand::Post(post) => Some(post),
                _ => None,
            })
            .collect()
    }

    fn starts(&mut self) -> Vec<u32> {
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .filter_map(|command| match command {
                install::Command::Start { total } => Some(total),
                _ => None,
            })
            .collect()
    }

    fn launched(&self) -> Option<Kind> {
        self.shell
            .aur
            .launched
            .as_ref()
            .map(|launch| launch.run().kind)
    }

    fn open_panel(&self) -> Option<Panel> {
        self.shell
            .panels
            .current()
            .map(|open| open.panel)
    }

    /// The run asks for its PIN.
    async fn asks_for_a_pin(&mut self) -> Vec<Seen> {
        self.job.send_replace(install::State {
            run_id: String::from("2"),
            unit_active: true,
            pam_stage: PamStage::Pin,
            auth_attempt: Some(1),
            job: Job { id: Some(String::from("2")), phase: Some(Phase::Auth), ..Job::default() },
            ..install::State::default()
        });
        let task = self
            .shell
            .updates_event(updates::Event::Changed);
        self.settle(task).await
    }
}

fn loaded(base: &str) -> Arc<Loaded> {
    Arc::new(Loaded {
        waiting: waiting(base),
        files: files(base),
        digest: files(base).digest(),
        srcinfo: SrcInfo {
            base: base.to_owned(),
            version: String::from("2.6.0-1"),
            ..SrcInfo::default()
        },
        changes: Vec::new(),
        labels: Vec::new(),
        needs: Needs::default(),
    })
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
    open(&mut rig.shell, Panel::AurReview);

    let loaded = loaded("example-tool");
    let request = Request::Approve { token: 7, loaded: Arc::clone(&loaded) };
    assert_eq!(rig.request(request).await, [Seen::Told(7, true)]);
    let stored = rig
        .store
        .approval("example-tool")
        .unwrap();
    assert_eq!(
        stored.digest, loaded.digest,
        "the files that were on the screen"
    );
    assert_eq!(
        stored.version, "2.6.0-1",
        "of the files, not of the check"
    );
    assert_eq!(stored.packages, ["example-tool"]);
    assert_eq!(rig.stand("example-tool"), Some(Stand::Approved));

    let request = Request::TakeBack { token: 8, base: String::from("example-tool") };
    assert_eq!(rig.request(request).await, [Seen::Told(8, true)]);
    assert_eq!(rig.store.approval("example-tool"), None);
    assert_eq!(rig.stand("example-tool"), Some(Stand::ToReview));
    assert_eq!(
        rig.launched(),
        None,
        "an approval alone starts nothing"
    );
}

#[tokio::test]
async fn a_press_is_answered_without_a_store() {
    let mut rig = Rig::new(&["example-tool"]).await;
    open(&mut rig.shell, Panel::AurReview);
    rig.shell.aur.store = None;
    let request = Request::Approve { token: 7, loaded: loaded("example-tool") };
    assert_eq!(rig.request(request).await, [Seen::Told(7, false)]);
}

#[tokio::test]
async fn an_older_read_never_replaces_a_newer_one() {
    let mut rig = Rig::new(&["example-tool"]).await;
    let older = rig.shell.aur.turn(|_| Ok(())).await;
    rig.approve("example-tool");
    let newer = rig.shell.aur.turn(|_| Ok(())).await;
    for read in [newer, older] {
        let task = rig.shell.aur_event(Event::Read(read));
        rig.settle(task).await;
    }
    assert_eq!(rig.stand("example-tool"), Some(Stand::Approved));
}

#[tokio::test]
async fn a_new_check_reaches_the_desk() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.waits
        .send_replace([waiting("example-tool"), waiting("example-lib")].into());
    let task = rig.shell.aur_event(Event::Checked);
    rig.settle(task).await;
    assert_eq!(rig.stand("example-lib"), Some(Stand::ToReview));
}

#[tokio::test]
async fn build_again_forgets_the_failure_and_builds_only_that_one() {
    let mut rig = Rig::new(&["example-tool", "example-lib"]).await;
    for base in ["example-tool", "example-lib"] {
        rig.approve(base);
    }
    let failure = Failure { digest: files("example-lib").digest(), error: String::from("cc") };
    rig.store
        .set_failed("example-lib", &failure)
        .unwrap();
    rig.read().await;
    assert_eq!(rig.stand("example-lib"), Some(Stand::Failed));

    let request = Request::BuildAgain { token: 3, base: String::from("example-lib") };
    rig.request(request).await;
    assert_eq!(rig.store.failed("example-lib"), None);
    let digest = files("example-lib").digest();
    assert_eq!(
        rig.shell.aur.launched,
        Some(Launch::AurBuild { bases: vec![(String::from("example-lib"), digest)] })
    );
}

#[tokio::test]
async fn one_press_leads_through_the_update_the_build_and_the_second_pin() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.approve("example-tool");
    rig.read().await;
    open(&mut rig.shell, Panel::AurReview);

    rig.request(Request::Run(Step::Update))
        .await;
    assert_eq!(rig.starts(), [12]);
    assert_eq!(rig.launched(), Some(Kind::Install));
    rig.ended(Kind::Install, Outcome::Done, true)
        .await;
    assert_eq!(rig.launched(), Some(Kind::AurBuild));

    rig.store
        .write_ready(&ready(&["example-tool"]))
        .unwrap();
    rig.ended(Kind::AurBuild, Outcome::Done, true)
        .await;
    assert_eq!(rig.launched(), Some(Kind::AurInstall));
    assert_eq!(rig.posts(), [], "the sheet says it");

    assert_eq!(
        rig.asks_for_a_pin().await,
        [Seen::Sheet(KeyboardInteractivity::None)],
        "keys typed into the review never reach a sheet that nobody asked for"
    );
    assert!(!rig.shell.auth_has_keyboard());
    assert_eq!(rig.open_panel(), Some(Panel::AurReview));
    let sheet = rig.sheet.unwrap();
    let task = rig.shell.update(Message::Auth(
        sheet,
        crate::auth::Message::Clicked,
    ));
    let seen = rig.settle(task).await;
    assert_eq!(
        seen.last(),
        Some(&Seen::Keyboard(KeyboardInteractivity::Exclusive)),
        "{seen:?}"
    );
    assert!(rig.shell.auth_has_keyboard());
    assert!(rig.starts().is_empty(), "no second update");
}

#[tokio::test]
async fn the_sheet_of_a_pressed_button_takes_the_keyboard() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.approve("example-tool");
    rig.store
        .write_ready(&ready(&["example-tool"]))
        .unwrap();
    rig.read().await;
    // The run before opened its sheet by itself.
    rig.shell.auth.sheet_waits(true);
    rig.request(Request::Run(Step::Install))
        .await;
    assert_eq!(rig.launched(), Some(Kind::AurInstall));
    assert_eq!(
        rig.asks_for_a_pin().await,
        [Seen::Sheet(KeyboardInteractivity::Exclusive)]
    );
    assert!(rig.shell.auth_has_keyboard());
}

#[tokio::test]
async fn a_closed_review_gets_a_toast_and_no_sheet() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.approve("example-tool");
    rig.read().await;
    rig.request(Request::Run(Step::Build))
        .await;
    rig.store
        .write_ready(&ready(&["example-tool"]))
        .unwrap();
    rig.ended(Kind::AurBuild, Outcome::Done, true)
        .await;
    assert_eq!(
        rig.launched(),
        Some(Kind::AurBuild),
        "no second run"
    );
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::INSTALL]);

    let task = rig.shell.updates_action(toast::INSTALL);
    rig.settle(task).await;
    assert_eq!(rig.launched(), Some(Kind::AurInstall));
    assert_eq!(
        rig.asks_for_a_pin().await,
        [Seen::Sheet(KeyboardInteractivity::Exclusive)],
        "the button of the toast was pressed"
    );
}

#[tokio::test]
async fn nothing_starts_until_the_unit_of_the_run_before_is_gone() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.approve("example-tool");
    rig.read().await;
    rig.request(Request::Run(Step::Update))
        .await;
    rig.ended(Kind::Install, Outcome::Done, false)
        .await;
    assert_eq!(rig.launched(), Some(Kind::Install));
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::BUILD]);
}

#[tokio::test]
async fn a_run_that_started_in_between_leaves_the_next_step_to_the_toast() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.approve("example-tool");
    rig.read().await;
    open(&mut rig.shell, Panel::AurReview);
    rig.request(Request::Run(Step::Build))
        .await;
    rig.store
        .write_ready(&ready(&["example-tool"]))
        .unwrap();
    rig.job
        .send_modify(|job| job.launching = true);
    rig.ended(Kind::AurBuild, Outcome::Done, true)
        .await;
    assert_eq!(rig.launched(), Some(Kind::AurBuild));
    let posts = rig.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(actions(&posts[0]), [toast::INSTALL]);
}

#[tokio::test]
async fn a_failed_or_stopped_update_builds_nothing() {
    for outcome in [Outcome::Failed, Outcome::Cancelled] {
        let mut rig = Rig::new(&["example-tool"]).await;
        rig.approve("example-tool");
        rig.read().await;
        rig.request(Request::Run(Step::Update))
            .await;
        rig.ended(Kind::Install, outcome, true)
            .await;
        assert_eq!(rig.launched(), Some(Kind::Install), "{outcome:?}");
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
    rig.approve("example-tool");
    rig.read().await;
    rig.job
        .send_modify(|job| job.launching = true);
    for step in [Step::Update, Step::Build] {
        rig.request(Request::Run(step)).await;
    }
    assert_eq!(rig.launched(), None);
    assert!(rig.starts().is_empty());
}

#[tokio::test]
async fn the_button_of_an_old_toast_opens_the_review() {
    for key in [toast::REVIEW, toast::BUILD, toast::INSTALL] {
        let mut rig = Rig::new(&["example-tool"]).await;
        let task = rig.shell.updates_action(key);
        rig.settle(task).await;
        assert_eq!(rig.launched(), None, "{key}");
        assert_eq!(rig.open_panel(), Some(Panel::AurReview), "{key}");
    }
}

#[tokio::test]
async fn the_second_sheet_lists_what_was_built() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.approve("example-tool");
    rig.store
        .write_ready(&ready(&["example-tool"]))
        .unwrap();
    rig.read().await;
    rig.request(Request::Run(Step::Install))
        .await;
    rig.asks_for_a_pin().await;
    let link = &rig.shell.auth.state.updates;
    assert_eq!(link.text().title, "Install 1 AUR package");
}

#[tokio::test]
async fn the_first_sheet_names_the_missing_build_tools() {
    let mut rig = Rig::new(&["example-tool"]).await;
    rig.approve("example-tool");
    let tool = Tool { name: String::from("example-cc"), version: String::from("3.0-1") };
    rig.store.set_needs(
        "example-tool",
        Needs { tools: vec![tool], ..Needs::default() },
    );
    rig.counts
        .send_modify(|state| state.updates.official = 0);
    rig.read().await;
    rig.request(Request::Run(Step::Update))
        .await;
    assert_eq!(
        rig.shell.aur.launched,
        Some(Launch::Install { total: 0, tools: vec![String::from("example-cc")] })
    );
    rig.asks_for_a_pin().await;
    let title = &rig
        .shell
        .auth
        .state
        .updates
        .text()
        .title;
    assert!(title.contains("example-cc"), "{title}");
}
