//! The PIN step in the review panel, with the real panel, its keys and its clicks. The test is the
//! runner.

use std::time::{Duration, Instant};

use deskshell_pacman::review::Stand;
use deskshell_system::install::{self, Command, Job, Kind, PamStage, Phase};
use deskshell_ui::anim::clock;
use deskshell_ui::focus_grab;
use iced::advanced::renderer::Headless as _;
use iced::advanced::{clipboard, mouse};
use iced::futures::StreamExt as _;
use iced::futures::executor::block_on;
use iced::keyboard::key::Named;
use iced::{Event as IcedEvent, Pixels, Point, Size, Task, window};
use iced_exwlshell::reexport::KeyboardInteractivity::{self, Exclusive, OnDemand};
use iced_exwlshell::reexport::Layer;
use iced_test::runtime::Action;
use iced_test::runtime::task::into_stream;
use iced_test::runtime::user_interface::{self, UserInterface};
use tokio::runtime::{self, Runtime};
use tokio::sync::{mpsc, watch};

use super::held_keys::{letter, named};
use super::{UPDATES, auth_key};
use crate::aur::desk::Desk;
use crate::aur::tests::entry;
use crate::auth::keyring::service as keyring;
use crate::auth::{Event, SheetKind, TAKEOVER_GRACE};
use crate::panels::{Op, Panel};
use crate::shell::tests::{known_output, one_output_with, open};
use crate::shell::{Message, Output, Shell};
use crate::updates;

const SIZE: Size = Size::new(3440.0, 1440.0);
const BESIDE: Point = Point::new(40.0, 1400.0);

/// One of the ways in which the panel goes away.
type Close = fn(&mut Review);

#[derive(Debug, PartialEq)]
enum Seen {
    Keyboard(window::Id, KeyboardInteractivity),
    /// The panel comes above a fullscreen window for the PIN, or goes back.
    Layer(window::Id, Layer),
    Sheet(KeyboardInteractivity),
    Closed(window::Id),
}

struct Review {
    runtime: Runtime,
    shell: Shell,
    id: window::Id,
    job: watch::Sender<install::State>,
    commands: mpsc::UnboundedReceiver<Command>,
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    cursor: mouse::Cursor,
    now: Instant,
    seen: Vec<Seen>,
}

impl Review {
    /// The panel is open with the keyboard and two packages in it.
    fn new() -> Self {
        let (mut shell, _) = one_output_with(known_output());
        let (sender, commands) = mpsc::unbounded_channel();
        let (job, state) = watch::channel(install::State::default());
        shell.updates = updates::Link::with_channels(sender, state);
        shell.aur.desk = Desk {
            entries: ["example-lib", "example-tool"]
                .map(|base| entry(base, Stand::Approved))
                .into(),
            ready: None,
        };
        let id = open(&mut shell, Panel::AurReview);
        let renderer = block_on(iced::Renderer::new(
            deskshell_ui::fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        let mut review = Self {
            runtime: runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .expect("a runtime"),
            shell,
            id,
            job,
            commands,
            renderer,
            cache: user_interface::Cache::new(),
            cursor: mouse::Cursor::Unavailable,
            now: Instant::now(),
            seen: Vec::new(),
        };
        review.keyboard(true);
        review.batch(&[]);
        review
    }

    fn update(&mut self, message: Message) {
        let task = clock::at(self.now, || self.shell.update(message));
        self.settle(task);
    }

    fn settle(&mut self, task: Task<Message>) {
        let Some(stream) = into_stream(task) else {
            return;
        };
        for action in self
            .runtime
            .block_on(stream.collect::<Vec<_>>())
        {
            match action {
                Action::Output(Message::KeyboardInteractivityChange {
                    id,
                    keyboard_interactivity,
                }) => self
                    .seen
                    .push(Seen::Keyboard(id, keyboard_interactivity)),
                Action::Output(Message::LayerChange { id, layer }) => {
                    self.seen.push(Seen::Layer(id, layer));
                }
                Action::Output(Message::NewLayerShell { settings, id }) => {
                    let auth = &self.shell.auth;
                    if auth.surface_of(id).is_some() && auth.host() != Some(id) {
                        self.seen
                            .push(Seen::Sheet(settings.keyboard_interactivity));
                    }
                }
                Action::Output(Message::RemoveWindow(id)) => self.seen.push(Seen::Closed(id)),
                Action::Output(message) => self.update(message),
                _ => {}
            }
        }
    }

    fn seen(&mut self) -> Vec<Seen> {
        std::mem::take(&mut self.seen)
    }

    /// One frame with these events, and what the shell makes of them.
    fn batch(&mut self, events: &[IcedEvent]) {
        let mut events = events.to_vec();
        events.push(IcedEvent::Window(window::Event::RedrawRequested(
            self.now,
        )));
        let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
        let mut messages = Vec::new();
        let statuses = {
            let mut ui = clock::at(self.now, || {
                UserInterface::build(
                    self.shell.view(self.id),
                    SIZE,
                    cache,
                    &mut self.renderer,
                )
            });
            let (_, statuses) = clock::at(self.now, || {
                ui.update(
                    &events,
                    self.cursor,
                    &mut self.renderer,
                    &mut clipboard::Null,
                    &mut messages,
                )
            });
            self.cache = ui.into_cache();
            statuses
        };
        let listens = self.shell.auth_hears_keys();
        for (event, status) in events.into_iter().zip(statuses) {
            if event == named(Named::Escape, true) {
                messages.push(Message::Escape(self.id));
            }
            if listens {
                messages.extend(auth_key(event, status, self.id));
            }
        }
        for message in messages {
            self.update(message);
        }
    }

    fn wait(&mut self, time: Duration) {
        self.now += time;
        self.batch(&[]);
    }

    fn tap(&mut self, key: Named) {
        self.batch(&[named(key, true)]);
        self.batch(&[named(key, false)]);
    }

    fn click(&mut self, at: Point) {
        self.cursor = mouse::Cursor::Available(at);
        for event in [
            mouse::Event::CursorMoved { position: at },
            mouse::Event::ButtonPressed(mouse::Button::Left),
            mouse::Event::ButtonReleased(mouse::Button::Left),
        ] {
            self.batch(&[IcedEvent::Mouse(event)]);
        }
    }

    fn keyboard(&mut self, has: bool) {
        self.update(Message::KeyboardFocus(self.id, has));
    }

    fn runs(&mut self, edit: impl FnOnce(&mut install::State)) {
        self.job.send_modify(edit);
        self.update(Message::Updates(updates::Event::Changed));
    }

    fn works(&mut self, kind: Kind) {
        self.runs(|state| {
            *state = install::State {
                run_id: String::from("1"),
                unit_active: true,
                runner_can_stop: kind == Kind::AurBuild,
                job: Job {
                    id: Some(String::from("1")),
                    kind,
                    phase: Some(Phase::Running),
                    ..Job::default()
                },
                ..install::State::default()
            };
        });
    }

    /// The run asks for its PIN, and the field is on the screen for long enough to take a press.
    fn asks(&mut self) {
        self.begins_to_ask();
        self.wait(TAKEOVER_GRACE);
    }

    fn begins_to_ask(&mut self) {
        self.works(Kind::Install);
        self.runs(|state| {
            state.job.phase = Some(Phase::Auth);
            state.pam_stage = PamStage::Pin;
            state.auth_attempt = Some(1);
            state.runner_can_stop = true;
        });
        self.batch(&[]);
    }

    fn cancelled(&mut self) {
        self.runs(|state| {
            state.job.phase = Some(Phase::Cancelled);
            state.pam_stage = PamStage::Idle;
            state.auth_attempt = None;
            state.unit_active = false;
        });
    }

    fn types(&mut self, text: &str) {
        for letter_of in text.chars() {
            self.batch(&[letter(letter_of.encode_utf8(&mut [0; 4]))]);
        }
    }

    fn pin(&self) -> &str {
        self.shell
            .auth
            .state
            .sheet(SheetKind::Updates)
            .pin()
    }

    fn commands(&mut self) -> Vec<String> {
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .map(|command| format!("{command:?}"))
            .collect()
    }

    fn is_open(&self) -> bool {
        self.shell
            .panels
            .current()
            .is_some_and(|open| open.id == self.id)
    }

    fn panel(&mut self, panel: Panel, op: Op) {
        let task = self.shell.panel_command(panel, op);
        self.settle(task);
    }

    fn loses_its_monitor(&mut self) {
        self.shell.outputs.push(Output {
            id: 2,
            name: Some(String::from("TEST-2")),
            logical: Some((2560, 1440)),
        });
        let task = self.shell.output_removed(1);
        self.settle(task);
    }
}

fn takes(id: window::Id) -> [Seen; 3] {
    [Seen::Layer(id, Layer::Overlay), Seen::Keyboard(id, OnDemand), Seen::Keyboard(id, Exclusive)]
}

fn shares(id: window::Id) -> [Seen; 2] {
    [Seen::Keyboard(id, OnDemand), Seen::Layer(id, Layer::Top)]
}

#[test]
fn the_panel_asks_for_the_pin_and_no_sheet_opens() {
    let mut review = Review::new();
    let id = review.id;
    review.asks();
    assert_eq!(
        review.seen(),
        takes(id),
        "exclusive, above a fullscreen window, and no surface"
    );
    assert_eq!(
        review.shell.auth.claim.away_since(),
        None,
        "it had the keyboard already"
    );

    // Every one of these means something in the review.
    review.types("1a s2");
    review.tap(Named::ArrowDown);
    review.tap(Named::PageDown);
    assert_eq!(review.pin(), "1a s2");
    assert!(
        review
            .shell
            .contents
            .aur_review
            .shows_run()
    );
    assert_eq!(review.commands(), [""; 0]);
    review.tap(Named::Enter);
    assert_eq!(
        review.commands(),
        [r#"SubmitPin { run_id: "1", prompt: Some(1), .. }"#]
    );

    review.runs(|state| {
        state.pam_stage = PamStage::Touch;
        state.pin_sent = true;
    });
    review.batch(&[]);
    review.tap(Named::Escape);
    review.click(BESIDE);
    assert!(
        review.is_open(),
        "the key still waits for the touch"
    );
    assert_eq!(review.commands(), [""; 0]);
    assert_eq!(review.seen(), []);

    review.works(Kind::Install);
    assert_eq!(
        review.seen(),
        shares(id),
        "a window can take the keyboard again"
    );
    assert!(!review.shell.auth_has_keyboard());
    assert!(
        review
            .shell
            .contents
            .aur_review
            .shows_run()
    );
}

/// The rule of the maintainer: what runs goes on, whatever closes the panel.
#[test]
fn closing_the_panel_never_stops_a_run() {
    let ways: [(&str, Close); 6] = [
        ("Esc", |review| review.tap(Named::Escape)),
        ("a click beside it", |review| review.click(BESIDE)),
        ("another panel", |review| {
            review.panel(Panel::Hub, Op::Show);
        }),
        ("ipc review toggle", |review| {
            review.panel(Panel::AurReview, Op::Toggle);
        }),
        ("ipc review hide", |review| {
            review.panel(Panel::AurReview, Op::Hide);
        }),
        ("its monitor", |review| {
            let task = review.shell.output_removed(1);
            review.settle(task);
        }),
    ];
    for kind in [Kind::Install, Kind::AurBuild, Kind::AurInstall] {
        for (way, close) in ways {
            for on_run in [true, false] {
                let mut review = Review::new();
                review.works(kind);
                if on_run {
                    review.tap(Named::Enter);
                }
                assert_eq!(
                    review
                        .shell
                        .contents
                        .aur_review
                        .shows_run(),
                    on_run
                );
                review.wait(TAKEOVER_GRACE);
                close(&mut review);
                let what = format!("{way} during {kind:?}, the run on the screen: {on_run}");
                assert!(!review.is_open(), "{what}");
                assert_eq!(review.commands(), [""; 0], "{what}");
                assert!(review.shell.updates.view.active, "{what}");
            }
        }
    }
}

#[test]
fn nothing_closes_the_panel_while_it_asks() {
    let mut review = Review::new();
    review.asks();
    review.types("12");
    review.seen();
    review.click(BESIDE);
    for panel in [Panel::AurReview, Panel::Hub, Panel::Calendar] {
        for op in [Op::Toggle, Op::Hide, Op::Show] {
            review.panel(panel, op);
            assert!(review.is_open(), "{panel:?} {op:?}");
        }
    }
    assert_eq!(review.pin(), "12");
    assert_eq!(review.seen(), []);
    assert_eq!(review.commands(), [""; 0]);
}

#[test]
fn escape_at_the_pin_cancels_the_run_and_keeps_the_panel() {
    let mut review = Review::new();
    review.asks();
    review.types("12");
    review.batch(&[named(Named::Escape, true)]);
    assert_eq!(review.commands(), [r#"Cancel { run_id: "1" }"#]);
    assert!(review.is_open());

    // The run is over while the key is still down, and nothing marks its repeats.
    review.cancelled();
    assert!(!review.shell.auth_has_keyboard());
    for _ in 0..3 {
        review.wait(Duration::from_millis(40));
        review.batch(&[named(Named::Escape, true)]);
    }
    assert!(review.is_open(), "it was for the PIN");
    assert!(
        !review
            .shell
            .contents
            .aur_review
            .shows_run()
    );
    assert_eq!(review.pin(), "");

    review.batch(&[named(Named::Escape, false)]);
    review.tap(Named::Escape);
    assert!(!review.is_open());
    assert_eq!(review.commands(), [""; 0]);
}

/// The field tells of its `Enter` before the key subscription tells of any key of that frame.
#[test]
fn an_escape_before_an_enter_in_one_frame_sends_no_pin_first() {
    let mut review = Review::new();
    review.asks();
    review.types("12");
    review.batch(&[named(Named::Escape, true), named(Named::Enter, true)]);
    let commands = review.commands();
    assert_eq!(commands[0], r#"Cancel { run_id: "1" }"#);
    review.cancelled();
    review.batch(&[named(Named::Escape, true)]);
    assert!(review.is_open(), "it was for the PIN");
}

/// The press was for the progress, which was there when it began.
#[test]
fn an_escape_as_the_pin_field_appears_does_nothing() {
    let mut review = Review::new();
    review.works(Kind::AurBuild);
    review.runs(|state| {
        state.run_id = String::from("2");
        state.job.kind = Kind::AurInstall;
        state.job.phase = Some(Phase::Auth);
        state.pam_stage = PamStage::Pin;
        state.auth_attempt = Some(1);
    });
    review.batch(&[]);
    review.tap(Named::Escape);
    assert!(review.is_open());
    assert_eq!(review.commands(), [""; 0]);
}

#[test]
fn the_sheet_asks_when_the_panel_goes_away() {
    let ways: [(&str, Close); 2] = [
        ("its monitor", Review::loses_its_monitor),
        ("the toolkit", |review| {
            review.update(Message::Closed(review.id));
        }),
    ];
    for (way, close) in ways {
        let mut review = Review::new();
        review.asks();
        review.types("12");
        review.seen();
        close(&mut review);
        assert!(!review.is_open(), "{way}");
        let seen = review.seen();
        assert!(
            seen.contains(&Seen::Sheet(Exclusive)),
            "{way}: {seen:?}"
        );
        assert_eq!(review.pin(), "", "{way}");
        assert_eq!(review.shell.auth.host(), None, "{way}");

        review.id = review.shell.auth.surfaces[UPDATES.index()]
            .expect("the sheet")
            .id;
        review.cache = user_interface::Cache::new();
        review.batch(&[]);
        review.tap(Named::Escape);
        assert_eq!(
            review.commands(),
            [""; 0],
            "{way}: nobody has read it yet"
        );
        review.wait(TAKEOVER_GRACE);
        review.tap(Named::Escape);
        assert_eq!(
            review.commands(),
            [r#"Cancel { run_id: "1" }"#],
            "{way}"
        );

        review.cancelled();
        review.seen();
        review.asks();
        assert!(
            review.shell.auth.host().is_some(),
            "{way}: the next PIN has a panel again"
        );
        let seen = review.seen();
        assert!(
            !seen.contains(&Seen::Sheet(Exclusive)),
            "{way}: {seen:?}"
        );
    }
}

/// Nobody hears of the release, because it goes to the surface that is gone.
#[test]
fn a_key_that_was_down_when_the_panel_went_away_works_on_the_sheet() {
    let mut review = Review::new();
    review.begins_to_ask();
    review.batch(&[named(Named::Escape, true)]);
    assert_eq!(
        review.commands(),
        [""; 0],
        "nobody has read it yet"
    );
    review.loses_its_monitor();
    review.id = review.shell.auth.surfaces[UPDATES.index()]
        .expect("the sheet")
        .id;
    review.cache = user_interface::Cache::new();
    review.batch(&[]);
    review.wait(TAKEOVER_GRACE);
    review.batch(&[named(Named::Escape, true)]);
    assert_eq!(review.commands(), [r#"Cancel { run_id: "1" }"#]);
}

/// Both change in one event, and the surface of the keyring is there until it is closed.
#[test]
fn a_pin_that_waited_behind_the_keyring_opens_the_panel() {
    let mut review = Review::new();
    review.panel(Panel::AurReview, Op::Hide);
    let prompt = keyring::test_state(keyring::test_prompt(keyring::Kind::Password, 1));
    review.update(Message::AuthEvent(Event::Keyring(prompt)));
    review.asks();
    assert_eq!(review.shell.auth.host(), None);
    review.seen();
    review.update(Message::AuthEvent(Event::Keyring(
        keyring::State::default(),
    )));
    assert!(review.shell.auth.host().is_some());
    let seen = review.seen();
    assert!(
        !seen.contains(&Seen::Sheet(Exclusive)),
        "{seen:?}"
    );
}

/// The window behind the panel gets the release of the key.
#[test]
fn escape_at_the_pin_closes_a_panel_without_packages() {
    let mut review = Review::new();
    review.shell.aur.desk = Desk::default();
    review.asks();
    review.batch(&[named(Named::Escape, true)]);
    assert_eq!(review.commands(), [r#"Cancel { run_id: "1" }"#]);
    review.cancelled();
    let ended = install::Ended {
        run_id: String::from("1"),
        kind: Kind::Install,
        outcome: install::Outcome::Cancelled,
        unit_gone: true,
        job: Box::new(Job::default()),
    };
    review.update(Message::Updates(updates::Event::Effects(vec![
        install::Effect::Ended(ended),
    ])));
    assert!(!review.is_open());
    assert!(!review.shell.auth_hears_keys());
}

#[test]
fn the_panel_takes_the_keyboard_again_after_a_lock() {
    let mut review = Review::new();
    let id = review.id;
    review.asks();
    review.seen();
    let lock = |review: &mut Review, locked| {
        review.update(Message::Grab(focus_grab::Event::LockChanged(
            locked,
        )));
        review.keyboard(!locked);
    };
    lock(&mut review, true);
    assert_eq!(review.seen(), []);
    lock(&mut review, false);
    assert_eq!(review.seen(), takes(id));

    review.works(Kind::Install);
    review.seen();
    lock(&mut review, true);
    lock(&mut review, false);
    assert_eq!(
        review.seen(),
        [],
        "without a PIN it stays on demand"
    );
}

#[test]
fn a_panel_without_the_keyboard_says_so() {
    let mut review = Review::new();
    review.keyboard(false);
    review.asks();
    assert!(
        review
            .shell
            .auth
            .claim
            .away_since()
            .is_some()
    );
    review.keyboard(true);
    assert_eq!(review.shell.auth.claim.away_since(), None);
}
