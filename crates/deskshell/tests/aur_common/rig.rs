//! The review panel in a window of its own, with real events and made-up instants.
#![allow(
    dead_code,
    reason = "each test file uses other parts of the rig"
)]

use std::borrow::Cow;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use deskshell::aur::desk::Desk;
use deskshell::aur::step::Way;
use deskshell::aur::{Inputs, Request};
use deskshell::auth::{self, Auth};
use deskshell::panel::aur_review::{AurReview, Fetched, Message};
use deskshell::panel::{self, Effect, Env};
use deskshell::updates::View;
use deskshell_pacman::Config;
use deskshell_pacman::review::{Loaded, Problem};
use deskshell_system::Updates;
use deskshell_system::install::{Job, Kind, PamStage, Phase, State as Run};
use deskshell_ui::anim::clock;
use deskshell_ui::{Theme, fonts};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::Headless as _;
use iced::advanced::widget::operation::{Outcome, Scrollable};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{clipboard, mouse};
use iced::futures::executor::block_on;
use iced::futures::{FutureExt as _, StreamExt as _};
use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{self, Key, Location, Modifiers};
use iced::window;
use iced::{Event, Pixels, Point, Rectangle, Size, Task, Vector};
use iced_test::runtime::Action;
use iced_test::runtime::task::into_stream;
use iced_test::runtime::user_interface::{self, UserInterface};

pub const MS: Duration = Duration::from_millis(1);
pub const FRAME: Duration = Duration::from_millis(20);
pub const SIZE: Size = Size::new(1440.0, 1080.0);

fn load_fonts() {
    static FONTS: Once = Once::new();
    FONTS.call_once(|| {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
    });
}

#[derive(Default)]
struct Texts(Vec<(String, Rectangle)>);

impl Operation for Texts {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.push((text.to_owned(), bounds));
    }
}

pub struct Rig {
    pub renderer: iced::Renderer,
    cache: user_interface::Cache,
    pub theme: Theme,
    sources: panel::Sources,
    pub review: AurReview,
    pub desk: Desk,
    pub official: Option<u32>,
    /// The last update check.
    pub system: Updates,
    /// Without it the panel fetches nothing.
    pub config: Option<Arc<Config>>,
    pub run: View,
    pub way: Way,
    /// The run asks for its PIN in this panel.
    pub pin: Option<Auth>,
    pub cursor: mouse::Cursor,
    pub now: Instant,
    pub effects: Vec<Effect>,
    /// Something asked for another frame since the last one.
    pub asks: bool,
}

pub fn press(key: char, repeat: bool) -> Event {
    let code = match key {
        'a' => Code::KeyA,
        's' => Code::KeyS,
        '1' => Code::Digit1,
        _ => panic!("no such key in these tests"),
    };
    let text = key.to_string();
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Character(text.as_str().into()),
        modified_key: Key::Character(text.as_str().into()),
        physical_key: Physical::Code(code),
        location: Location::Standard,
        modifiers: Modifiers::default(),
        text: Some(text.into()),
        repeat,
    })
}

pub fn release(key: char) -> Event {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        location,
        modifiers,
        ..
    }) = press(key, false)
    else {
        unreachable!();
    };
    Event::Keyboard(keyboard::Event::KeyReleased {
        key,
        modified_key,
        physical_key,
        location,
        modifiers,
    })
}

pub fn named(named: Named, code: Code) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(named),
        modified_key: Key::Named(named),
        physical_key: Physical::Code(code),
        location: Location::Standard,
        modifiers: Modifiers::default(),
        text: None,
        repeat: false,
    })
}

pub fn down() -> Event {
    named(Named::ArrowDown, Code::ArrowDown)
}

pub fn up() -> Event {
    named(Named::ArrowUp, Code::ArrowUp)
}

pub fn page_down() -> Event {
    named(Named::PageDown, Code::PageDown)
}

fn draw(
    ui: &mut UserInterface<'_, panel::Message, iced::Theme, iced::Renderer>,
    renderer: &mut iced::Renderer,
    cursor: mouse::Cursor,
) {
    let text_color = Theme::default().colors.text_primary;
    let style = iced::advanced::renderer::Style { text_color };
    ui.draw(renderer, &iced::Theme::Dark, &style, cursor);
}

pub fn space() -> Event {
    named(Named::Space, Code::Space)
}

pub fn page_up() -> Event {
    named(Named::PageUp, Code::PageUp)
}

/// A run of this kind that works.
pub fn works(kind: Kind) -> Run {
    Run {
        run_id: String::from("1"),
        unit_active: true,
        runner_can_stop: kind == Kind::AurBuild,
        job: Job {
            id: Some(String::from("1")),
            kind,
            phase: Some(Phase::Running),
            download: Some(-1),
            ..Job::default()
        },
        ..Run::default()
    }
}

/// A run of this kind that waits for its PIN, or for a touch.
pub fn asks(kind: Kind, stage: PamStage) -> Run {
    let mut run = works(kind);
    run.job.phase = Some(Phase::Auth);
    run.pam_stage = stage;
    run.auth_attempt = Some(1);
    run.submitted_attempt = (stage == PamStage::Touch).then_some(1);
    run.runner_can_stop = true;
    run
}

pub const HOLD: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
pub const LET_GO: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

impl Rig {
    pub fn new(desk: Desk) -> Self {
        load_fonts();
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        let mut rig = Self {
            renderer,
            cache: user_interface::Cache::new(),
            theme: Theme::default(),
            sources: panel::Sources::default(),
            review: AurReview::default(),
            desk,
            official: Some(0),
            system: Updates::default(),
            config: None,
            run: View::default(),
            way: Way::default(),
            pin: None,
            cursor: mouse::Cursor::Unavailable,
            now: Instant::now(),
            effects: Vec::new(),
            asks: true,
        };
        rig.open();
        rig
    }

    fn with_env<T>(
        &mut self,
        run: impl FnOnce(&mut AurReview, &Env<'_>, &mut Vec<Effect>) -> T,
    ) -> T {
        let mut env = self.sources.env(&self.theme);
        env.updates = Some(&self.run);
        env.aur = Some(Inputs {
            desk: &self.desk,
            official: self.official,
            system: &self.system,
            config: self.config.as_ref(),
            way: &self.way,
        });
        env.pin = self.pin.as_ref();
        clock::at(self.now, || {
            run(&mut self.review, &env, &mut self.effects)
        })
    }

    pub fn open(&mut self) {
        let task = self.with_env(|review, env, _| review.open(env));
        self.operate(task);
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        self.asks = true;
        self.with_env(|review, env, effects| review.update(message, env, effects))
    }

    pub fn send(&mut self, message: Message) {
        let task = self.update(message);
        self.operate(task);
    }

    /// Opens the panel and waits for the files that it fetches.
    pub fn open_and_fetch(&mut self) {
        let task = self.with_env(|review, env, _| review.open(env));
        let messages: Vec<_> = into_stream(task).map_or_else(Vec::new, |stream| {
            block_on(
                stream
                    .filter_map(async |action| match action {
                        Action::Output(message) => Some(message),
                        _ => None,
                    })
                    .collect(),
            )
        });
        for message in messages {
            self.send(message);
        }
    }

    /// The files of a package arrive, in the first opening of the panel.
    pub fn fetched(&mut self, result: Result<Loaded, (&str, Problem)>) {
        let (base, result) = match result {
            Ok(loaded) => (
                loaded.waiting.base.clone(),
                Ok(Box::new(Fetched::new(loaded, 100))),
            ),
            Err((base, problem)) => (base.to_owned(), Err(problem)),
        };
        self.send(Message::Fetched { opening: 1, base, result });
    }

    pub fn with_ui<T>(
        &mut self,
        run: impl FnOnce(
            &mut UserInterface<'_, panel::Message, iced::Theme, iced::Renderer>,
            &mut iced::Renderer,
        ) -> T,
    ) -> T {
        let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
        let mut env = self.sources.env(&self.theme);
        env.updates = Some(&self.run);
        env.aur = Some(Inputs {
            desk: &self.desk,
            official: self.official,
            system: &self.system,
            config: self.config.as_ref(),
            way: &self.way,
        });
        env.pin = self.pin.as_ref();
        let mut ui = clock::at(self.now, || {
            UserInterface::build(
                self.review.view(&env),
                SIZE,
                cache,
                &mut self.renderer,
            )
        });
        let out = run(&mut ui, &mut self.renderer);
        self.cache = ui.into_cache();
        out
    }

    pub fn runs(&mut self, run: &Run) {
        self.runs_with(run, Auth::default());
    }

    /// What the shell knows of the run. A run that asks does it in this panel.
    pub fn runs_with(&mut self, run: &Run, mut auth: Auth) {
        self.run.write(run, true);
        auth.updates.set_job(run);
        auth.event(auth::Event::Updates, &mut Vec::new());
        self.pin = self.run.auth_visible.then_some(auth);
        self.send(Message::Refresh);
    }

    fn operate(&mut self, task: Task<Message>) {
        let Some(mut stream) = into_stream(task) else {
            return;
        };
        // A task that is ready still yields once. A download is not waited for.
        while let Some(action) = (0..3)
            .find_map(|_| stream.next().now_or_never())
            .flatten()
        {
            let mut operation = match action {
                Action::Widget(operation) => operation,
                Action::Output(message) => {
                    self.send(message);
                    continue;
                }
                _ => continue,
            };
            // The frame that the message before it asked for can be over by now.
            self.asks = false;
            self.with_ui(|ui, renderer| {
                loop {
                    ui.operate(renderer, operation.as_mut());
                    match operation.finish() {
                        Outcome::Chain(next) => operation = next,
                        Outcome::None | Outcome::Some(()) => break,
                    }
                }
            });
        }
    }

    /// Everything that came since the last frame goes into one view, as in the shell. Only then do
    /// the messages change anything, and what they do to the widgets comes last.
    pub fn batch(&mut self, events: &[Event]) {
        let redraw = |event: &Event| {
            matches!(
                event,
                Event::Window(window::Event::RedrawRequested(_))
            )
        };
        self.events(events, events.iter().any(redraw));
    }

    fn events(&mut self, events: &[Event], draws: bool) {
        let tasks: Vec<_> = self
            .messages(events, draws)
            .into_iter()
            .map(|message| self.update(message))
            .collect();
        for task in tasks {
            self.operate(task);
        }
    }

    /// What the events say, before the panel hears it.
    pub fn messages(&mut self, events: &[Event], draws: bool) -> Vec<Message> {
        let (cursor, now) = (self.cursor, self.now);
        let mut messages = Vec::new();
        let state = self.with_ui(|ui, renderer| {
            let (state, _) = clock::at(now, || {
                ui.update(
                    events,
                    cursor,
                    renderer,
                    &mut clipboard::Null,
                    &mut messages,
                )
            });
            if draws {
                draw(ui, renderer, cursor);
            }
            state
        });
        let waits = matches!(
            state,
            user_interface::State::Updated { redraw_request: window::RedrawRequest::Wait, .. }
        );
        self.asks = !waits || self.asks && !draws;
        messages
            .into_iter()
            .map(|message| match message {
                panel::Message::AurReview(message) => message,
                _ => panic!("a message of another panel"),
            })
            .collect()
    }

    /// Only the frames that something asks for.
    pub fn rest(&mut self) {
        for _ in 0..100 {
            if !self.asks {
                return;
            }
            self.frame(FRAME);
        }
        panic!("it never stops to draw");
    }

    pub fn frame(&mut self, after: Duration) {
        self.now += after;
        let redraw = Event::Window(window::Event::RedrawRequested(self.now));
        self.batch(&[redraw]);
    }

    /// The event of a frame, but the frame itself is lost.
    pub fn lost_frame(&mut self, after: Duration) {
        self.now += after;
        let redraw = Event::Window(window::Event::RedrawRequested(self.now));
        self.events(&[redraw], false);
    }

    /// Frames for this long.
    pub fn play(&mut self, time: Duration) {
        let end = self.now + time;
        while self.now < end {
            self.frame(FRAME.min(end - self.now));
        }
    }

    /// Long enough for every rule about time.
    pub fn read(&mut self) {
        self.play(1100 * MS);
    }

    /// Every text on the panel.
    pub fn texts(&mut self) -> Vec<(String, Rectangle)> {
        let mut texts = Texts::default();
        self.with_ui(|ui, renderer| ui.operate(renderer, &mut texts));
        texts.0
    }

    pub fn find_all(&mut self, wanted: &str) -> Vec<Rectangle> {
        self.texts()
            .into_iter()
            .filter(|(text, _)| text == wanted)
            .map(|(_, bounds)| bounds)
            .collect()
    }

    pub fn find(&mut self, wanted: &str) -> Option<Rectangle> {
        self.find_all(wanted).first().copied()
    }

    pub fn point_at(&mut self, wanted: &str) {
        let bounds = self
            .find(wanted)
            .unwrap_or_else(|| panic!("no {wanted} on the panel"));
        self.point(bounds.center());
    }

    pub fn point(&mut self, at: Point) {
        self.cursor = mouse::Cursor::Available(at);
        self.batch(&[Event::Mouse(mouse::Event::CursorMoved { position: at })]);
    }

    pub fn requests(&mut self) -> Vec<Request> {
        self.effects
            .drain(..)
            .map(|effect| match effect {
                Effect::Aur(request) => request,
                other => panic!("no request of the review: {other:?}"),
            })
            .collect()
    }
}

#[derive(Default)]
struct Offsets(Vec<(Rectangle, f32)>);

impl Operation for Offsets {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        self.0.push((bounds, translation.y));
    }
}

impl Rig {
    /// Every list on the panel with its place, the packages first and the diff last.
    pub fn lists(&mut self) -> Vec<(Rectangle, f32)> {
        let mut offsets = Offsets::default();
        self.with_ui(|ui, renderer| ui.operate(renderer, &mut offsets));
        offsets.0
    }

    pub fn shoot(&mut self, file: &std::path::Path) {
        let (width, height, rgba) = self.pixels(2.0);
        image::save_buffer(
            file,
            &rgba,
            width,
            height,
            image::ColorType::Rgba8,
        )
        .expect("write PNG");
    }

    pub fn pixels(&mut self, scale: f32) -> (u32, u32, Vec<u8>) {
        let cursor = self.cursor;
        self.with_ui(|ui, renderer| draw(ui, renderer, cursor));
        let (width, height) = (
            (SIZE.width * scale) as u32,
            (SIZE.height * scale) as u32,
        );
        let back = iced::Color::from_rgb8(0x3a, 0x4a, 0x6b);
        let rgba = self
            .renderer
            .screenshot(Size::new(width, height), scale, back);
        (width, height, rgba)
    }
}
