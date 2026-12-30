//! The auth sheets' shake and step change, driven frame by frame with made-up instants.

use std::borrow::Cow;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant, SystemTime};

use deskshell::auth::faillock::{Faillock, Read};
use deskshell::auth::keyring::service::{Kind, Prompt, State as KeyringState, Token};
use deskshell::auth::keyring::view::{Message as KeyringMessage, PASSWORD_ID};
use deskshell::auth::sheet::Message as SheetMessage;
use deskshell::auth::{
    Auth, Event, FAILLOCK_POLL, Message, Request, Secret, SheetKind, Surface, TAKEOVER_GRACE,
};
use deskshell_auth::faillock::{Config, Tally};
use deskshell_auth::touch::TouchState;
use deskshell_polkit::{Command, Flow, Identity, Stage as FlowStage};
use deskshell_system::install::{self, Job, PamStage, Phase};
use deskshell_system::{Package, Updates};
use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{State, isolate};
use deskshell_ui::{Theme, fonts};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{Id, Operation, operation};
use iced::advanced::{clipboard, mouse};
use iced::futures::executor::block_on;
use iced::keyboard::{self, Key, key};
use iced::window::{self, RedrawRequest};
use iced::{Color, Event as IcedEvent, Pixels, Point, Rectangle, Size};
use iced_test::runtime::user_interface::{self, UserInterface};
use jiff::tz::TimeZone;

const POLKIT: Surface = Surface::Sheet(SheetKind::Polkit);
const UPDATES: Surface = Surface::Sheet(SheetKind::Updates);
const POLKIT_PIN: &str = "auth-polkit-pin";
const UPDATES_PIN: &str = "auth-updates-pin";
const BACK: Color = Color::from_rgb8(0x3a, 0x4a, 0x6b);
const WAITING: TouchState =
    TouchState { gpg: None, u2f: Some(true), gpg_overdue: false, u2f_overdue: false };
const IDLE: TouchState = TouchState { u2f: Some(false), ..WAITING };
/// The polkit form's submit arrow, with the touch step's Cancel in the same place.
const ARROW: Point = Point::new(644.0, 114.0);
/// The polkit form's own Cancel.
const FORM_CANCEL: Point = Point::new(645.0, 176.0);
const UPDATES_ARROW: Point = Point::new(644.0, 295.0);
const KEYRING_CONTINUE: Point = Point::new(620.0, 165.0);
/// Past every grace, fade and shake.
const LATER: u32 = 2000;

fn load_fonts() {
    static FONTS: Once = Once::new();
    FONTS.call_once(|| {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
    });
}

fn flow(cookie: &str, conversation: u64, stage: FlowStage) -> Flow {
    Flow {
        prompt: conversation,
        cookie: cookie.to_owned(),
        action_id: String::from("org.example.test"),
        message: String::from("Authentication is required to restart 'example.service'."),
        icon_name: String::new(),
        identity: Identity { uid: 1000, name: Some(String::from("tester")) },
        conversation,
        stage,
        submitted: false,
        failed: false,
        error: None,
        info: None,
    }
}

fn prompt() -> FlowStage {
    FlowStage::Prompt { text: String::from("PIN:"), echo: false }
}

struct FindInput {
    id: Id,
    bounds: Option<Rectangle>,
}

impl Operation for FindInput {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn text_input(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        _state: &mut dyn operation::TextInput,
    ) {
        if id == Some(&self.id) {
            self.bounds = Some(bounds);
        }
    }
}

struct Shot {
    redraw: RedrawRequest,
    /// How many rounds of messages the frame brought.
    rounds: usize,
    /// The PIN input's left edge.
    field: Option<f32>,
    height: u32,
    pixels: Vec<u8>,
}

struct Rig {
    auth: Auth,
    surface: Surface,
    input: Id,
    cursor: mouse::Cursor,
    theme: Theme,
    scale: f32,
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    start: Instant,
    requests: Vec<Request>,
    /// How far the surface is behind the height it was asked for.
    behind: u32,
    height: u32,
    /// Every new height the surface got. The shell sizes it after each event and each message.
    heights: Vec<u32>,
}

impl Rig {
    fn new(surface: Surface, input: &'static str) -> Self {
        load_fonts();
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self {
            auth: Auth::new(Faillock::new(TimeZone::UTC)),
            surface,
            input: Id::new(input),
            cursor: mouse::Cursor::Unavailable,
            theme: Theme::default(),
            scale: 1.0,
            renderer,
            cache: user_interface::Cache::new(),
            start: Instant::now(),
            requests: Vec::new(),
            behind: 0,
            height: 0,
            heights: Vec::new(),
        }
    }

    /// A polkit sheet at rest that asks for a PIN and takes every key and press from 0 on.
    fn polkit() -> Self {
        let mut rig = Self::new(POLKIT, POLKIT_PIN);
        rig.start -= TAKEOVER_GRACE;
        rig.event(0, Event::Touch(IDLE));
        rig.event(0, Event::Flow(Some(flow("a", 1, prompt()))));
        rig.shoot(0);
        rig.start += TAKEOVER_GRACE;
        rig
    }

    fn at(&self, ms: u32) -> Instant {
        self.start + Duration::from_millis(ms.into())
    }

    fn event(&mut self, ms: u32, event: Event) {
        let Self { auth, requests, .. } = self;
        let now = self.start + Duration::from_millis(ms.into());
        clock::at(now, || auth.event(event, requests));
        self.size();
    }

    fn size(&mut self) {
        let height = self.auth.height(self.surface);
        if self.height != height {
            self.height = height;
            self.heights.push(height);
        }
    }

    fn message(&mut self, ms: u32, message: Message) {
        let now = self.at(ms);
        let Self { auth, requests, surface, .. } = self;
        clock::at(now, || {
            auth.message_at(*surface, message, now, requests);
        });
        self.size();
    }

    fn type_pin(&mut self, ms: u32, pin: &str) {
        let request = self
            .auth
            .sheet(SheetKind::Polkit)
            .request();
        self.message(
            ms,
            Message::Sheet(SheetMessage::Input(request, Secret::new(pin))),
        );
    }

    fn submit(&mut self, ms: u32) {
        self.message(ms, Message::Sheet(SheetMessage::Submit));
    }

    /// What the agent and the reader report between a sent PIN and the touch.
    fn wait_for_touch(&mut self, ms: u32, conversation: u64) {
        let checking = Flow { submitted: true, ..flow("a", conversation, FlowStage::Checking) };
        self.event(ms, Event::Flow(Some(checking)));
        self.event(ms, Event::Touch(WAITING));
    }

    fn refuse(&mut self, ms: u32, conversation: u64) {
        self.event(ms, Event::Touch(IDLE));
        let failed = Flow { failed: true, ..flow("a", conversation, prompt()) };
        self.event(ms, Event::Flow(Some(failed)));
    }

    /// Types and sends a PIN, waits for the touch at rest, then refuses it at `ms`.
    fn refused(ms: u32) -> Self {
        let mut rig = Self::polkit();
        rig.type_pin(100, "123456");
        rig.submit(100);
        rig.wait_for_touch(110, 1);
        rig.shoot(100);
        rig.shoot(ms - 1);
        rig.refuse(ms, 2);
        rig
    }

    fn send(&mut self, ms: u32, events: &[IcedEvent]) -> Shot {
        let now = self.at(ms);
        let mut rounds = 0;
        let mut events = events.to_vec();
        events.push(IcedEvent::Window(window::Event::RedrawRequested(
            now,
        )));
        loop {
            let height = self.auth.height(self.surface) - self.behind;
            let size = Size::new(self.surface.width() as f32, height as f32);
            let cache = std::mem::take(&mut self.cache);
            let mut messages = Vec::new();
            let mut ui = clock::at(now, || {
                UserInterface::build(
                    self.auth
                        .view(self.surface, &self.theme, self.scale),
                    size,
                    cache,
                    &mut self.renderer,
                )
            });
            let (state, _) = clock::at(now, || {
                ui.update(
                    &events,
                    self.cursor,
                    &mut self.renderer,
                    &mut clipboard::Null,
                    &mut messages,
                )
            });
            let user_interface::State::Updated { redraw_request, .. } = state else {
                panic!("the widgets are outdated");
            };
            if messages.is_empty() {
                let (field, pixels) = picture(
                    &mut ui,
                    &mut self.renderer,
                    &self.input,
                    self.cursor,
                    size,
                );
                self.cache = ui.into_cache();
                return Shot { redraw: redraw_request, rounds, field, height, pixels };
            }
            self.cache = ui.into_cache();
            rounds += 1;
            assert!(rounds < 6, "it never settles: {messages:?}");
            for message in messages {
                self.message(ms, message);
            }
            events.drain(..events.len() - 1);
        }
    }

    fn shoot(&mut self, ms: u32) -> Shot {
        self.send(ms, &[])
    }

    fn click(&mut self, ms: u32, at: Point) {
        self.cursor = mouse::Cursor::Available(at);
        self.send(
            ms,
            &[
                IcedEvent::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                IcedEvent::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            ],
        );
        self.cursor = mouse::Cursor::Unavailable;
    }

    /// Frames from one build at `from`, as the surface gets them while no message comes.
    fn play(&mut self, from: u32, frames: &[u32]) -> Vec<Shot> {
        let height = self.auth.height(self.surface);
        let size = Size::new(self.surface.width() as f32, height as f32);
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(self.at(from), || {
            UserInterface::build(
                self.auth
                    .view(self.surface, &self.theme, self.scale),
                size,
                cache,
                &mut self.renderer,
            )
        });
        let shots = frames
            .iter()
            .map(|&ms| {
                let now = self.start + Duration::from_millis(ms.into());
                let redraw = IcedEvent::Window(window::Event::RedrawRequested(now));
                let mut messages = Vec::new();
                let (state, _) = ui.update(
                    &[redraw],
                    self.cursor,
                    &mut self.renderer,
                    &mut clipboard::Null,
                    &mut messages,
                );
                let user_interface::State::Updated { redraw_request, .. } = state else {
                    panic!("the widgets are outdated");
                };
                assert!(messages.is_empty(), "{ms} ms: {messages:?}");
                let (field, pixels) = picture(
                    &mut ui,
                    &mut self.renderer,
                    &self.input,
                    self.cursor,
                    size,
                );
                Shot { redraw: redraw_request, rounds: 0, field, height, pixels }
            })
            .collect();
        self.cache = ui.into_cache();
        shots
    }

    /// The last trace of the old step and the first one of the new, a moment before and after
    /// `ms`. At `ms` itself nothing is drawn, so a piece that does not fade would not show.
    fn around(&mut self, ms: u32) -> [Shot; 2] {
        let moment = Duration::from_micros(1);
        self.start -= moment;
        let before = self.shoot(ms);
        self.start += moment * 2;
        let after = self.shoot(ms);
        self.start -= moment;
        [before, after]
    }

    /// The same state on a surface that mounted at `since`, so only the rings move.
    fn mounted(&mut self, since: u32, ms: u32) -> Vec<u8> {
        let kept = std::mem::take(&mut self.cache);
        self.shoot(since);
        let shot = self.shoot(ms);
        self.cache = kept;
        shot.pixels
    }

    fn fresh(&mut self, ms: u32) -> Vec<u8> {
        self.mounted(ms, ms)
    }

    /// What the view of now makes of `events`, before anybody acts on it.
    fn read(&mut self, ms: u32, events: &[IcedEvent]) -> Vec<Message> {
        let size = Size::new(
            self.surface.width() as f32,
            self.auth.height(self.surface) as f32,
        );
        let cache = std::mem::take(&mut self.cache);
        let mut messages = Vec::new();
        clock::at(self.at(ms), || {
            let mut ui = UserInterface::build(
                self.auth
                    .view(self.surface, &self.theme, self.scale),
                size,
                cache,
                &mut self.renderer,
            );
            let _ = ui.update(
                events,
                self.cursor,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            self.cache = ui.into_cache();
        });
        messages
    }

    /// As the shell does when a keyring prompt opens.
    fn focus(&mut self) {
        let size = Size::new(
            self.surface.width() as f32,
            self.auth.height(self.surface) as f32,
        );
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(
            self.auth
                .view(self.surface, &self.theme, self.scale),
            size,
            cache,
            &mut self.renderer,
        );
        ui.operate(
            &self.renderer,
            &mut operation::focusable::focus::<()>(self.input.clone()),
        );
        self.cache = ui.into_cache();
    }

    /// The rebuild a message brings, on a surface that gets no frame.
    fn rebuild(&mut self, ms: u32) {
        let size = Size::new(
            self.surface.width() as f32,
            self.auth.height(self.surface) as f32,
        );
        let cache = std::mem::take(&mut self.cache);
        let ui = clock::at(self.at(ms), || {
            UserInterface::build(
                self.auth
                    .view(self.surface, &self.theme, self.scale),
                size,
                cache,
                &mut self.renderer,
            )
        });
        self.cache = ui.into_cache();
    }

    /// The PIN that went to the agent since the last call.
    fn sent(&mut self) -> Option<String> {
        self.requests
            .drain(..)
            .find_map(|request| match request {
                Request::Polkit(Command::Respond { response, .. }) => {
                    Some(response.as_str().to_owned())
                }
                _ => None,
            })
    }

    /// Whether a cancel went to the agent since the last call.
    fn cancelled(&mut self) -> bool {
        self.requests
            .drain(..)
            .any(|request| matches!(request, Request::Polkit(Command::Cancel { .. })))
    }
}

/// The PIN input's left edge and what is drawn.
fn picture(
    ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
    renderer: &mut iced::Renderer,
    input: &Id,
    cursor: mouse::Cursor,
    size: Size,
) -> (Option<f32>, Vec<u8>) {
    let mut find = FindInput { id: input.clone(), bounds: None };
    ui.operate(renderer, &mut find);
    ui.draw(
        renderer,
        &iced::Theme::Dark,
        &renderer::Style { text_color: Color::WHITE },
        cursor,
    );
    let pixels = renderer.screenshot(
        Size::new(size.width as u32, size.height as u32),
        1.0,
        BACK,
    );
    (find.bounds.map(|bounds| bounds.x), pixels)
}

fn digit(text: &str) -> IcedEvent {
    let key = Key::Character(text.into());
    IcedEvent::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: Some(text.into()),
        repeat: false,
    })
}

fn difference(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(a, b)| f64::from(a.abs_diff(*b)))
        .sum()
}

fn near(a: &[u8], b: &[u8]) -> bool {
    a.iter()
        .zip(b)
        .all(|(a, b)| a.abs_diff(*b) <= 1)
}

/// The inside of the card between its rows 30 and `bottom`, where nothing but the glass is left.
fn is_bare(shot: &Shot, bottom: usize) -> bool {
    let width = shot.pixels.len() / 4 / shot.height as usize;
    let glass = &shot.pixels[(100 * width + 10) * 4..][..4];
    (30..bottom).all(|y| {
        let row = (y * width + 28) * 4..(y * width + width - 28) * 4;
        shot.pixels[row]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| near(pixel, glass))
    })
}

/// The furthest left and right in a stretch of a shake.
fn reach(shifts: &[f32]) -> (f32, f32) {
    shifts
        .iter()
        .fold((0.0, 0.0), |(low, high), shift| {
            (shift.min(low), shift.max(high))
        })
}

#[test]
fn a_refused_pin_shakes_the_field_once() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::polkit();
    let rest = rig
        .shoot(0)
        .field
        .expect("the PIN field");
    let mut rig = Rig::refused(LATER);
    let shifts: Vec<f32> = (0..=600)
        .map(|ms| {
            rig.shoot(LATER + ms)
                .field
                .expect("the PIN field")
                - rest
        })
        .collect();
    assert!(
        shifts[..90]
            .iter()
            .all(|shift| *shift == 0.0),
        "it waits until the field comes back"
    );
    assert_eq!(reach(&shifts[90..223]), (-8.0, 8.0));
    assert_eq!(reach(&shifts[224..356]), (-8.0, 8.0));
    assert_eq!(reach(&shifts[357..490]), (-4.0, 4.0));
    assert!(
        shifts[490..]
            .iter()
            .all(|shift| *shift == 0.0),
        "back in its place"
    );

    // The error stays on the sheet, and every event builds it again.
    for tick in 0..20 {
        let ms = LATER + 700 + tick * 50;
        rig.event(ms, Event::Clock(36_000 + u64::from(tick)));
        let failed = Flow { failed: true, ..flow("a", 2, prompt()) };
        rig.event(ms, Event::Flow(Some(failed)));
        let shot = rig.shoot(ms);
        assert_eq!(shot.field, Some(rest));
        assert_eq!(shot.redraw, RedrawRequest::Wait);
    }
}

#[test]
fn each_refused_pin_shakes_again() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::refused(LATER);
    let rest = rig.shoot(LATER).field;
    rig.sent();
    // The next PIN goes out in the middle of the shake and is refused fast.
    rig.shoot(LATER + 150);
    rig.type_pin(LATER + 160, "654321");
    rig.shoot(LATER + 160);
    rig.submit(LATER + 170);
    assert_eq!(rig.sent().as_deref(), Some("654321"));
    rig.wait_for_touch(LATER + 171, 2);
    rig.shoot(LATER + 171);
    rig.refuse(LATER + 200, 3);
    rig.shoot(LATER + 200);
    assert_eq!(
        rig.shoot(LATER + 200 + 90 + 33).field,
        rest.map(|x| x - 8.0),
        "a whole new shake"
    );
    let end = rig.shoot(LATER + 200 + 490);
    assert_eq!(
        (end.field, end.redraw),
        (rest, RedrawRequest::Wait)
    );
}

#[test]
fn typing_and_submit_work_from_the_first_frame_after_a_refusal() {
    let _motion = isolate(State::DEFAULT);
    for ms in [0, 1, 40, 89, 120, 200, 400] {
        let mut rig = Rig::refused(LATER);
        rig.shoot(LATER);
        rig.shoot(LATER + ms);
        let shot = rig.send(LATER + ms, &[digit("7")]);
        let sheet = rig.auth.sheet(SheetKind::Polkit);
        assert_eq!(sheet.pin(), "7", "{ms} ms");
        if ms < 90 {
            assert!(
                shot.pixels == rig.fresh(LATER + ms),
                "{ms} ms: the dot shows whole in the frame of its key"
            );
        }
        rig.sent();
        rig.submit(LATER + ms);
        assert_eq!(rig.sent().as_deref(), Some("7"), "{ms} ms");
    }
}

#[test]
fn the_steps_fade_through_and_the_card_does_not() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::polkit();
    rig.type_pin(100, "123456");
    let form = rig.shoot(100).pixels;
    rig.submit(LATER);
    rig.wait_for_touch(LATER, 1);
    let first = rig.shoot(LATER).pixels;
    for shot in rig.around(LATER + 90) {
        assert!(is_bare(&shot, 190), "a piece does not fade");
    }
    let empty = rig.shoot(LATER + 90).pixels;
    assert!(
        difference(&first, &empty) > 0.8 * difference(&form, &empty),
        "the form is still there"
    );
    let left =
        |ms, rig: &mut Rig| difference(&rig.shoot(ms).pixels, &empty) / difference(&first, &empty);
    let mut again = Rig::polkit();
    again.type_pin(100, "123456");
    again.shoot(100);
    again.submit(LATER);
    again.wait_for_touch(LATER, 1);
    again.shoot(LATER);
    assert!((0.45..0.55).contains(&left(LATER + 45, &mut again)));

    // The radius' corner, the ring and the glass, which no step covers.
    let width = POLKIT.width() as usize;
    for (x, y) in [(0, 0), (350, 0), (350, 1), (10, 100), (690, 100)] {
        let at = (y * width + x) * 4;
        assert_eq!(empty[at..at + 4], form[at..at + 4], "{x} {y}");
    }

    let half = rig.shoot(LATER + 160).pixels;
    let touch = rig.shoot(LATER + 230).pixels;
    assert!(
        touch == rig.mounted(LATER, LATER + 230),
        "at rest it is today's step"
    );
    let share = difference(&half, &empty) / difference(&touch, &empty);
    assert!((0.4..0.6).contains(&share), "{share}");

    let back = LATER + 1000;
    rig.event(back, Event::Touch(IDLE));
    let checking = rig.shoot(back).pixels;
    rig.refuse(back, 2);
    let first = rig.shoot(back).pixels;
    assert_ne!(
        first.len(),
        checking.len(),
        "the card grew for the form"
    );
    // Only the rows both cards have compare.
    let rows = 0..190 * width * 4;
    assert!(
        first[rows.clone()] == checking[rows.clone()],
        "the old step is there, and in its place"
    );
    for shot in rig.around(back + 90) {
        assert!(is_bare(&shot, 190), "a piece does not fade");
    }
    assert!(
        rig.shoot(back + 90).pixels[rows.clone()] == empty[rows],
        "the same empty card both ways"
    );
    let rest = rig.shoot(back + 700).pixels;
    assert!(rest == rig.fresh(back + 700));
}

#[test]
fn the_steps_and_the_shake_go_on_with_no_rebuild_between_frames() {
    let _motion = isolate(State::DEFAULT);
    let touch = || {
        let mut rig = Rig::polkit();
        rig.type_pin(100, "123456");
        rig.shoot(100);
        rig.submit(LATER);
        rig.wait_for_touch(LATER, 1);
        rig
    };
    let steps: [&dyn Fn() -> Rig; 2] = [&touch, &|| Rig::refused(LATER)];
    let frames = [10, 45, 89, 90, 123, 160, 230, 300, 489, 490, 700].map(|ms| LATER + ms);
    for start in steps {
        let mut rebuilt = start();
        rebuilt.shoot(LATER);
        let mut rig = start();
        rig.shoot(LATER);
        let played = rig.play(LATER, &frames);
        for (ms, shot) in frames.into_iter().zip(played) {
            let wanted = rebuilt.shoot(ms);
            assert_eq!(
                (shot.field, shot.redraw),
                (wanted.field, wanted.redraw),
                "{ms} ms"
            );
            assert!(shot.pixels == wanted.pixels, "{ms} ms");
        }
    }
}

#[test]
fn a_press_on_the_field_in_the_step_change_keeps_the_next_digits() {
    let _motion = isolate(State::DEFAULT);
    for ms in [0, 1, 45, 89, 90, 200] {
        let mut rig = Rig::refused(LATER);
        rig.shoot(LATER);
        let field = rig.shoot(LATER + ms).field.unwrap();
        rig.cursor = mouse::Cursor::Available(Point::new(field + 60.0, ARROW.y));
        let left = mouse::Button::Left;
        // One batch, since a rebuild between the events gives the field its focus back.
        rig.send(
            LATER + ms,
            &[
                IcedEvent::Mouse(mouse::Event::ButtonPressed(left)),
                IcedEvent::Mouse(mouse::Event::ButtonReleased(left)),
                digit("7"),
            ],
        );
        rig.send(LATER + ms + 1, &[digit("8")]);
        assert_eq!(
            rig.auth.sheet(SheetKind::Polkit).pin(),
            "78",
            "{ms} ms"
        );
    }
}

#[test]
fn a_double_click_on_the_arrow_does_not_cancel_the_request() {
    let long = State { scale: 3.0, on: true };
    let zero = State { scale: 0.0, on: true };
    let off = State { scale: 1.0, on: false };
    for state in [State::DEFAULT, long, zero, off] {
        let _motion = isolate(state);
        for ms in [0, 1, 45, 89, 90, 150, 250, 399] {
            let mut rig = Rig::polkit();
            rig.type_pin(LATER, "123456");
            rig.shoot(LATER);
            rig.click(LATER, ARROW);
            assert_eq!(rig.sent().as_deref(), Some("123456"));
            // The key asks for the touch in between, which does not start the wait again.
            rig.wait_for_touch(LATER, 1);
            rig.click(LATER + ms, ARROW);
            assert!(!rig.cancelled(), "{ms} ms at {state:?}");
            rig.event(LATER + 399, Event::Touch(IDLE));
            rig.click(LATER + 400, ARROW);
            assert!(rig.cancelled(), "now Cancel works, at {state:?}");
        }
    }
}

#[test]
fn a_double_click_on_the_arrow_does_not_cancel_the_second_try_either() {
    let _motion = isolate(State::DEFAULT);
    const AGAIN: u32 = 2 * LATER;
    for ms in [0, 90, 399] {
        let mut rig = Rig::refused(LATER);
        assert_eq!(rig.sent().as_deref(), Some("123456"));
        rig.type_pin(AGAIN, "654321");
        rig.shoot(AGAIN);
        rig.click(AGAIN, ARROW);
        assert_eq!(rig.sent().as_deref(), Some("654321"));
        rig.wait_for_touch(AGAIN, 2);
        rig.click(AGAIN + ms, ARROW);
        assert!(!rig.cancelled(), "{ms} ms");
        rig.click(AGAIN + 400, ARROW);
        assert!(rig.cancelled(), "now Cancel works");
    }
}

#[test]
fn a_press_in_the_wait_does_not_cancel_on_its_release() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::polkit();
    rig.type_pin(LATER, "123456");
    rig.shoot(LATER);
    rig.click(LATER, ARROW);
    rig.cursor = mouse::Cursor::Available(ARROW);
    let left = mouse::Button::Left;
    rig.send(
        LATER + 300,
        &[IcedEvent::Mouse(mouse::Event::ButtonPressed(left))],
    );
    rig.send(
        LATER + 500,
        &[IcedEvent::Mouse(mouse::Event::ButtonReleased(left))],
    );
    assert!(!rig.cancelled());
}

#[test]
fn the_wait_is_for_the_pointer_and_does_not_show() {
    let _motion = isolate(State::DEFAULT);
    let waiting = || {
        let mut rig = Rig::polkit();
        rig.type_pin(LATER, "123456");
        rig.shoot(LATER);
        rig.submit(LATER);
        rig.cursor = mouse::Cursor::Available(ARROW);
        rig
    };
    let mut rig = waiting();
    rig.shoot(LATER);
    let wait = rig.shoot(LATER + 399);
    assert!(
        wait.pixels == rig.mounted(LATER + 1000, LATER + 1399),
        "Cancel looks as it does after the wait"
    );

    let mut rig = waiting();
    rig.message(LATER + 1, Message::Escape);
    assert!(rig.cancelled(), "Escape does not wait");
}

#[test]
fn a_click_in_a_long_fade_shows_the_new_step() {
    let _motion = isolate(State { scale: 100.0, on: true });
    let mut rig = Rig::polkit();
    rig.type_pin(LATER, "123456");
    rig.shoot(LATER);
    rig.submit(LATER);
    rig.shoot(LATER);
    let now = LATER + 1000;
    rig.click(now, FORM_CANCEL);
    assert!(
        !rig.cancelled(),
        "nothing acts on a dropped press"
    );
    assert!(rig.shoot(now).pixels == rig.mounted(LATER, now));
    rig.click(now + 200, ARROW);
    assert!(rig.cancelled(), "the touch step's Cancel");
}

#[test]
fn a_fading_step_takes_no_click() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::polkit();
    rig.click(LATER, FORM_CANCEL);
    assert!(rig.cancelled(), "at rest the form's Cancel works");
    for ms in [0, 1, 45, 89] {
        let mut rig = Rig::polkit();
        rig.type_pin(LATER, "123456");
        rig.shoot(LATER);
        rig.submit(LATER);
        rig.click(LATER + ms, FORM_CANCEL);
        assert!(!rig.cancelled(), "{ms} ms after the PIN step");

        let mut rig = Rig::refused(LATER);
        rig.shoot(LATER);
        rig.click(LATER + ms, ARROW);
        assert!(!rig.cancelled(), "{ms} ms after the touch step");
    }
}

#[test]
fn a_new_request_shows_whole_at_once() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::polkit();
    rig.type_pin(100, "123456");
    rig.submit(100);
    rig.wait_for_touch(100, 1);
    rig.shoot(100);
    rig.shoot(LATER);
    rig.event(LATER, Event::Touch(IDLE));
    rig.event(LATER, Event::Flow(Some(flow("b", 1, prompt()))));
    let shot = rig.shoot(LATER);
    assert!(shot.pixels == rig.fresh(LATER));
    assert_eq!(shot.redraw, RedrawRequest::Wait);

    rig.message(LATER + 10, Message::Escape);
    assert!(!rig.cancelled(), "the grace holds");
    rig.message(
        LATER + 20,
        Message::Released(deskshell::auth::Key::Escape),
    );
    let grace = LATER + TAKEOVER_GRACE.as_millis() as u32;
    rig.message(grace, Message::Escape);
    assert!(rig.cancelled(), "and is as long as before");
}

#[test]
fn a_press_held_over_a_new_request_does_not_cancel_it() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::polkit();
    rig.cursor = mouse::Cursor::Available(FORM_CANCEL);
    let left = mouse::Button::Left;
    rig.send(
        LATER,
        &[IcedEvent::Mouse(mouse::Event::ButtonPressed(left))],
    );
    rig.event(
        LATER + 100,
        Event::Flow(Some(flow("b", 1, prompt()))),
    );
    rig.shoot(LATER + 100);
    rig.send(
        LATER + 1000,
        &[IcedEvent::Mouse(mouse::Event::ButtonReleased(left))],
    );
    assert!(!rig.cancelled(), "the press was for the last one");
    rig.click(LATER + 1001, FORM_CANCEL);
    assert!(rig.cancelled(), "a press of its own cancels it");
}

#[test]
fn a_press_on_a_freshly_opened_prompt_does_nothing_for_the_grace() {
    let _motion = isolate(State::DEFAULT);
    let open = || {
        let mut rig = Rig::new(POLKIT, POLKIT_PIN);
        rig.event(0, Event::Touch(IDLE));
        rig.event(0, Event::Flow(Some(flow("a", 1, prompt()))));
        rig.shoot(0);
        rig.type_pin(10, "123456");
        rig.shoot(10);
        rig
    };
    let left = mouse::Button::Left;
    let press = IcedEvent::Mouse(mouse::Event::ButtonPressed(left));
    let release = IcedEvent::Mouse(mouse::Event::ButtonReleased(left));
    let grace = TAKEOVER_GRACE.as_millis() as u32;
    for at in [FORM_CANCEL, ARROW] {
        for released in [grace - 1, LATER] {
            let mut rig = open();
            rig.cursor = mouse::Cursor::Available(at);
            rig.send(grace - 1, std::slice::from_ref(&press));
            rig.send(released, std::slice::from_ref(&release));
            assert!(
                rig.requests
                    .iter()
                    .all(|request| !matches!(request, Request::Polkit(_))),
                "{at} released at {released} ms"
            );
        }
    }
    let mut rig = open();
    rig.click(grace, FORM_CANCEL);
    assert!(rig.cancelled());
    let mut rig = open();
    rig.click(grace, ARROW);
    assert_eq!(rig.sent().as_deref(), Some("123456"));
}

#[test]
fn a_press_right_after_the_unlock_does_nothing_for_the_grace() {
    let _motion = isolate(State::DEFAULT);
    let grace = TAKEOVER_GRACE.as_millis() as u32;
    for at in [FORM_CANCEL, ARROW] {
        let mut rig = Rig::polkit();
        rig.type_pin(LATER, "123456");
        rig.auth
            .lock_changed(true, rig.at(LATER));
        rig.click(LATER + 1000, at);
        let unlock = LATER + 2000;
        rig.auth
            .lock_changed(false, rig.at(unlock));
        rig.click(unlock + grace - 1, at);
        assert!(
            rig.requests
                .iter()
                .all(|request| !matches!(request, Request::Polkit(_))),
            "{at}"
        );
        rig.click(unlock + grace, at);
        if at == ARROW {
            assert_eq!(rig.sent().as_deref(), Some("123456"));
        } else {
            assert!(rig.cancelled());
        }
    }
}

// The toolkit hands a service's news to the shell before the messages of the keys it read in the
// same turn.
#[test]
fn a_digit_read_with_the_next_request_stays_out_of_its_field() {
    let _motion = isolate(State::DEFAULT);
    let polkit = |rig: &mut Rig| {
        let next = Event::Flow(Some(flow("b", 1, prompt())));
        rig.event(LATER + 1, next);
    };
    let updates = |rig: &mut Rig| {
        let mut next = install(PamStage::Pin, 1);
        next.run_id = String::from("2");
        next.job.id = Some(String::from("2"));
        rig.auth.updates.set_job(&next);
        rig.event(LATER + 1, Event::Updates);
    };
    let next: [(_, _, fn(&mut Rig)); 2] = [
        (SheetKind::Polkit, Rig::polkit(), polkit),
        (SheetKind::Updates, updates_sheet(), updates),
    ];
    for (kind, mut rig, next) in next {
        rig.send(LATER, &[digit("1")]);
        rig.send(LATER, &[digit("2")]);
        let late = rig.read(LATER + 1, &[digit("3")]);
        next(&mut rig);
        for message in late {
            rig.message(LATER + 1, message);
        }
        assert_eq!(rig.auth.sheet(kind).pin(), "", "{kind:?}");
        rig.send(LATER + 2, &[digit("4")]);
        assert_eq!(
            rig.auth.sheet(kind).pin(),
            "4",
            "{kind:?} takes a digit with its first frame"
        );
    }
}

#[test]
fn a_new_request_drops_the_shake_of_the_last_one() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::refused(LATER);
    let rest = rig.shoot(LATER).field;
    assert_ne!(rig.shoot(LATER + 123).field, rest);
    rig.event(
        LATER + 124,
        Event::Flow(Some(flow("b", 1, prompt()))),
    );
    let shot = rig.shoot(LATER + 124);
    assert_eq!(
        (shot.field, shot.redraw),
        (rest, RedrawRequest::Wait)
    );
}

#[test]
fn the_motion_sends_no_messages() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::refused(LATER);
    rig.shoot(LATER);
    for ms in 1..490 {
        let shot = rig.shoot(LATER + ms);
        assert_eq!(shot.rounds, 0, "{ms} ms");
        assert_eq!(shot.redraw, RedrawRequest::NextFrame, "{ms} ms");
    }
}

#[test]
fn a_sheet_without_frames_shows_the_end() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::polkit();
    rig.type_pin(100, "123456");
    rig.shoot(100);
    rig.submit(100);
    rig.wait_for_touch(110, 1);
    rig.rebuild(110);
    let shot = rig.shoot(5000);
    assert!(shot.pixels == rig.fresh(5000));

    let mut rig = Rig::refused(LATER);
    rig.rebuild(LATER);
    let shot = rig.shoot(LATER + 5000);
    assert_eq!(shot.redraw, RedrawRequest::Wait);
    assert!(shot.pixels == rig.fresh(LATER + 5000));
}

#[test]
fn motion_off_changes_the_step_and_reports_the_error_in_one_frame() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        let mut rig = Rig::polkit();
        let rest = rig.shoot(50).field;
        rig.type_pin(100, "123456");
        rig.shoot(100);
        rig.submit(100);
        // The rings go on, as they did before, so only the picture tells.
        rig.event(
            100,
            Event::Flow(Some(Flow {
                submitted: true,
                ..flow("a", 1, FlowStage::Checking)
            })),
        );
        let shot = rig.shoot(100);
        assert!(shot.pixels == rig.fresh(100));
        assert_eq!(shot.redraw, RedrawRequest::Wait);
        rig.refuse(200, 2);
        for ms in [200, 233, 300, 323] {
            let shot = rig.shoot(ms);
            assert_eq!(
                (shot.field, shot.redraw),
                (rest, RedrawRequest::Wait)
            );
        }
    }
}

#[test]
fn the_field_moves_by_whole_physical_pixels() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::refused(LATER);
    rig.scale = 1.25;
    let rest = rig
        .shoot(LATER)
        .field
        .expect("the PIN field");
    let mut furthest: f32 = 0.0;
    for ms in 90..490 {
        let shift = rig
            .shoot(LATER + ms)
            .field
            .expect("the PIN field")
            - rest;
        let pixels = shift * 1.25;
        assert!(
            (pixels - pixels.round()).abs() < 1e-3,
            "{ms} ms: {pixels}"
        );
        furthest = furthest.max(shift.abs());
    }
    assert_eq!(furthest, 8.0);
}

fn install(stage: PamStage, attempt: i64) -> install::State {
    install::State {
        run_id: String::from("1"),
        unit_active: true,
        pam_stage: stage,
        auth_attempt: Some(attempt),
        job: Job { id: Some(String::from("1")), phase: Some(Phase::Auth), ..Job::default() },
        ..install::State::default()
    }
}

fn packages() -> Vec<Package> {
    let package = |name: &str, aur, reboot| Package {
        name: name.to_owned(),
        old: String::from("1.0-1"),
        new: String::from("1.1-1"),
        aur,
        reboot,
    };
    vec![
        package("linux", false, true),
        package("example", false, false),
        package("example-git", true, false),
    ]
}

fn updates_sheet() -> Rig {
    listing(packages(), None)
}

fn listing(packages: Vec<Package>, error: Option<String>) -> Rig {
    let mut rig = Rig::new(UPDATES, UPDATES_PIN);
    rig.list(packages, error);
    rig.stage(0, PamStage::Pin, 1);
    rig.shoot(0);
    rig
}

impl Rig {
    fn list(&mut self, packages: Vec<Package>, error: Option<String>) {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let updates = Updates {
            total: packages.len() as u32,
            official: packages
                .iter()
                .filter(|package| !package.aur)
                .count() as u32,
            packages,
            checked_at: Some(now),
            error,
            ..Updates::default()
        };
        self.auth
            .updates
            .set_updates(&updates, now);
    }

    fn stage(&mut self, ms: u32, stage: PamStage, attempt: i64) {
        self.auth
            .updates
            .set_job(&install(stage, attempt));
        self.event(ms, Event::Updates);
    }
}

#[test]
fn the_updates_sheet_resizes_once_and_its_list_fades() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = updates_sheet();
    let tall = rig.shoot(LATER).height;
    rig.heights.clear();
    rig.stage(LATER, PamStage::Touch, 1);
    for ms in (0..=300).step_by(10) {
        rig.shoot(LATER + ms);
    }
    let [low] = rig.heights[..] else {
        panic!(
            "one resize, at the step change: {:?}",
            rig.heights
        );
    };
    assert!(low < tall, "the list leaves with the PIN step");

    let mut rig = updates_sheet();
    rig.shoot(LATER);
    rig.stage(LATER, PamStage::Touch, 1);
    rig.shoot(LATER);
    for shot in rig.around(LATER + 90) {
        assert!(
            is_bare(&shot, low as usize - 30),
            "a piece of the list does not fade"
        );
    }

    // The first refusal brings a taller text, and the second one the same.
    for (attempt, back) in [(2, LATER + 1000), (3, LATER + 3000)] {
        assert_eq!(rig.height, low);
        rig.heights.clear();
        rig.stage(back, PamStage::Pin, attempt);
        for ms in (0..=600).step_by(10) {
            rig.shoot(back + ms);
        }
        let [refused] = rig.heights[..] else {
            panic!("and once back: {:?}", rig.heights);
        };
        assert!(refused > tall, "the error takes two lines");
        assert!(rig.shoot(back + 600).pixels == rig.fresh(back + 600));
        rig.stage(back + 1000, PamStage::Touch, attempt);
        rig.shoot(back + 1000);
        rig.shoot(back + 1500);
    }
    rig.stage(LATER + 5000, PamStage::Pin, 4);
    rig.shoot(LATER + 5000);
    for shot in rig.around(LATER + 5090) {
        assert!(
            is_bare(&shot, tall as usize - 30),
            "a piece of the list does not fade"
        );
    }
}

#[test]
fn the_updates_sheet_resizes_once_with_motion_off() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        let mut rig = updates_sheet();
        let tall = rig.shoot(100).height;
        rig.stage(100, PamStage::Touch, 1);
        rig.shoot(100);
        rig.heights.clear();
        rig.stage(200, PamStage::Pin, 2);
        let shot = rig.shoot(200);
        assert_eq!(
            rig.heights,
            [shot.height],
            "in the first frame of the form"
        );
        assert!(shot.height > tall);
        assert!(shot.pixels == rig.fresh(200));
    }
}

#[test]
fn a_list_that_changed_in_the_touch_step_brings_no_second_resize() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = updates_sheet();
    let tall = rig.shoot(LATER).height;
    rig.stage(LATER, PamStage::Touch, 1);
    rig.shoot(LATER);
    rig.list(packages().split_off(2), None);
    rig.event(LATER + 500, Event::Updates);
    rig.shoot(LATER + 500);
    rig.heights.clear();
    rig.stage(LATER + 1000, PamStage::Pin, 2);
    let shot = rig.shoot(LATER + 1000);
    assert_eq!(rig.heights, [shot.height]);
    assert!(shot.height < tall);
}

#[test]
fn the_updates_sheet_grows_back_without_a_frame() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = updates_sheet();
    let tall = rig.shoot(LATER).height;
    rig.stage(LATER, PamStage::Touch, 1);
    let low = rig.shoot(LATER).height;
    let back = LATER + 1000;
    rig.shoot(back);
    rig.heights.clear();
    rig.stage(back, PamStage::Pin, 2);
    rig.rebuild(back);
    rig.event(back + 1, Event::Touch(WAITING));
    assert!(
        rig.heights.is_empty(),
        "it waits for the first frame"
    );
    let poll = back + FAILLOCK_POLL.as_millis() as u32;
    rig.event(poll, Event::PollFaillock);
    rig.rebuild(poll);
    assert_eq!(rig.heights, [tall], "and not for ever");
    let shot = rig.shoot(back + 5000);
    assert!(shot.height > tall && low < tall);
    assert!(shot.pixels == rig.fresh(back + 5000));

    // Both step changes come between two frames, so the form that stood there never left and has
    // no new height to report.
    rig.heights.clear();
    rig.stage(back + 6000, PamStage::Checking, 2);
    rig.stage(back + 6000, PamStage::Pin, 3);
    rig.shoot(back + 6000);
    rig.event(back + 8000, Event::PollFaillock);
    assert_eq!(rig.height, shot.height);
}

#[test]
fn a_sheet_that_opens_again_is_whole_at_once() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = updates_sheet();
    let tall = rig.shoot(LATER).height;
    rig.stage(LATER, PamStage::Touch, 1);
    rig.shoot(LATER);
    rig.auth
        .updates
        .set_job(&install::State::default());
    rig.event(LATER + 100, Event::Updates);
    rig.stage(LATER + 101, PamStage::Pin, 1);
    assert_eq!(rig.height, tall);
}

#[test]
fn every_list_fades_whole() {
    let _motion = isolate(State::DEFAULT);
    let many = (0..12)
        .map(|index| Package {
            name: format!("example-{index}"),
            old: String::from("1.0-1"),
            new: String::from("1.1-1"),
            ..Package::default()
        })
        .collect();
    let error = Some(String::from("The last check failed"));
    for mut rig in [listing(Vec::new(), None), listing(many, error)] {
        rig.shoot(LATER);
        rig.stage(LATER, PamStage::Touch, 1);
        rig.shoot(LATER);
        for shot in rig.around(LATER + 90) {
            assert!(is_bare(&shot, shot.height as usize - 30));
        }
    }
}

#[test]
fn a_refused_pin_shakes_the_updates_sheet() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = updates_sheet();
    let rest = rig
        .shoot(LATER)
        .field
        .expect("the PIN field");
    rig.stage(LATER, PamStage::Checking, 1);
    rig.shoot(LATER);
    let back = LATER + 1000;
    rig.stage(back, PamStage::Pin, 2);
    rig.shoot(back);
    assert_eq!(rig.shoot(back + 123).field, Some(rest - 8.0));
    assert_eq!(rig.shoot(back + 490).field, Some(rest));
}

fn password_prompt(sender: &str, serial: u64, warning: &str) -> Event {
    Event::Keyring(KeyringState {
        prompt: Some(Arc::new(Prompt {
            token: Token {
                sender: Arc::from(sender),
                callback: Arc::from("/org/gnome/keyring/Prompt/p1"),
                round: serial,
                serial,
            },
            kind: Kind::Password,
            title: String::from("Unlock Keyring"),
            message: String::from("Authentication required"),
            description: String::new(),
            warning: warning.to_owned(),
            password_new: false,
            choice_label: String::new(),
            choice_chosen: false,
            continue_label: String::new(),
            cancel_label: String::new(),
            yubikey_available: false,
            password_fallback: false,
        })),
        pending: false,
    })
}

#[test]
fn a_form_on_a_card_that_is_too_short_keeps_its_place() {
    let _motion = isolate(State::DEFAULT);
    let refused = Rig::refused(LATER);
    let updates = updates_sheet();
    let mut keyring = Rig::new(Surface::Keyring, PASSWORD_ID);
    keyring.event(0, password_prompt(":1.7", 1, ""));
    for (name, mut rig) in [("polkit", refused), ("updates", updates), ("keyring", keyring)] {
        rig.shoot(LATER);
        let whole = rig.shoot(2 * LATER);
        for behind in [1, 23, 40] {
            rig.behind = behind;
            let short = rig.shoot(2 * LATER);
            assert_eq!(short.height, whole.height - behind);
            // The card's own round corners are at its bottom.
            let rows = short.height as usize - 30;
            let kept = rows * rig.surface.width() as usize * 4;
            assert!(
                short.pixels[..kept] == whole.pixels[..kept],
                "the {name} form moved on a card {behind} px too short"
            );
        }
    }
}

#[test]
fn a_refused_keyring_password_shakes_at_once() {
    let _motion = isolate(State::DEFAULT);
    let keyring = |sender: &str| {
        let mut rig = Rig::new(Surface::Keyring, PASSWORD_ID);
        rig.event(0, password_prompt(":1.7", 1, ""));
        let rest = rig
            .shoot(0)
            .field
            .expect("the password field");
        rig.message(
            LATER,
            Message::Keyring(KeyringMessage::Password(1, Secret::new("wrong"))),
        );
        rig.message(LATER, Message::Keyring(KeyringMessage::Continue));
        rig.shoot(LATER);
        rig.event(
            LATER + 100,
            password_prompt(sender, 2, "The unlock password was incorrect"),
        );
        rig.shoot(LATER + 100);
        let swung = rig
            .shoot(LATER + 133)
            .field
            .map(|x| x - rest);
        let over = rig
            .shoot(LATER + 500)
            .field
            .map(|x| x - rest);
        (swung, over)
    };
    assert_eq!(keyring(":1.7"), (Some(-8.0), Some(0.0)));
    assert_eq!(
        keyring(":1.9"),
        (Some(0.0), Some(0.0)),
        "another client's warning is not about this password"
    );
}

/// The rows where two pictures of one surface differ.
fn changed_rows(a: &Shot, b: &Shot) -> Option<(usize, usize)> {
    assert_eq!(a.pixels.len(), b.pixels.len(), "the height stays");
    let row = a.pixels.len() / a.height as usize;
    let mut rows = a
        .pixels
        .chunks(row)
        .zip(b.pixels.chunks(row))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(y, _)| y);
    let first = rows.next()?;
    Some((first, rows.next_back().unwrap_or(first)))
}

fn new_password() -> Event {
    let Event::Keyring(KeyringState { prompt: Some(prompt), .. }) = password_prompt(":1.7", 1, "")
    else {
        unreachable!()
    };
    let prompt = Prompt { password_new: true, ..Prompt::clone(&prompt) };
    Event::Keyring(KeyringState { prompt: Some(Arc::new(prompt)), pending: false })
}

#[test]
fn only_the_field_says_that_the_keyboard_is_gone() {
    let _motion = isolate(State::DEFAULT);
    let keyring = |event: Event| {
        let mut rig = Rig::new(Surface::Keyring, PASSWORD_ID);
        rig.event(0, event);
        rig.shoot(0);
        rig
    };
    let password = |rig: &mut Rig, text: &str| {
        let text = Secret::new(text);
        rig.message(
            LATER,
            Message::Keyring(KeyringMessage::Password(1, text)),
        );
    };
    let mut typed = Rig::polkit();
    typed.type_pin(LATER, "1234");
    let mut failed = Rig::refused(LATER);
    failed.shoot(LATER);
    let mut mismatch = keyring(new_password());
    password(&mut mismatch, "one");
    mismatch.message(
        LATER,
        Message::Keyring(KeyringMessage::Confirm(1, Secret::new("two"))),
    );
    let mut long = keyring(password_prompt(":1.7", 1, ""));
    password(&mut long, &"x".repeat(200));
    let warned = keyring(password_prompt(
        ":1.7",
        1,
        "The password was incorrect",
    ));
    let cases = [
        ("polkit", Rig::polkit(), 1),
        ("polkit, typed", typed, 1),
        ("polkit, refused", failed, 1),
        ("updates", updates_sheet(), 1),
        (
            "keyring",
            keyring(password_prompt(":1.7", 1, "")),
            1,
        ),
        ("keyring, long", long, 1),
        ("keyring, warning", warned, 1),
        ("keyring, two fields", mismatch, 2),
    ];
    for (name, mut rig, fields) in cases {
        rig.shoot(2 * LATER);
        let with = rig.shoot(2 * LATER);
        let height = rig.auth.height(rig.surface);
        assert!(rig.auth.set_away(true));
        assert!(
            !rig.auth.set_away(true),
            "it says so once: {name}"
        );
        rig.shoot(2 * LATER);
        let without = rig.shoot(2 * LATER);
        let (first, last) = changed_rows(&with, &without).expect(name);
        let most = 56 * fields + 14 * (fields - 1);
        assert!(
            last - first <= most,
            "{name}: rows {first} to {last} are more than the fields"
        );
        assert_eq!(rig.auth.height(rig.surface), height, "{name}");
        assert!(rig.auth.set_away(false));
        rig.shoot(2 * LATER);
        assert!(
            rig.shoot(2 * LATER).pixels == with.pixels,
            "{name}: it looks as before when the keyboard is back"
        );
    }
}

#[test]
fn a_prompt_that_takes_no_text_says_nothing_about_the_keyboard() {
    let _motion = isolate(State::DEFAULT);
    let sent = |touch| {
        let mut rig = Rig::polkit();
        rig.type_pin(100, "123456");
        rig.submit(100);
        rig.wait_for_touch(110, 1);
        rig.event(120, Event::Touch(touch));
        rig
    };
    let mut starting = Rig::new(POLKIT, POLKIT_PIN);
    starting.start -= TAKEOVER_GRACE;
    starting.event(
        0,
        Event::Flow(Some(flow("a", 1, FlowStage::Starting))),
    );
    starting.shoot(0);
    starting.start += TAKEOVER_GRACE;
    starting.type_pin(100, "123456");
    starting.submit(100);
    let mut locked = Rig::polkit();
    let tally = Tally::Known(vec![36_000, 36_010, 36_020]);
    locked.event(
        0,
        Event::Faillock(Read { config: Config::default(), tally }, 36_030),
    );
    let mut pending = Rig::new(Surface::Keyring, PASSWORD_ID);
    let Event::Keyring(asked) = password_prompt(":1.7", 1, "") else { unreachable!() };
    pending.event(
        0,
        Event::Keyring(KeyringState { pending: true, ..asked }),
    );
    for (name, mut rig) in [
        ("touch", sent(WAITING)),
        ("check", sent(IDLE)),
        ("start", starting),
        ("lockout", locked),
        ("keyring check", pending),
    ] {
        rig.shoot(LATER);
        let with = rig.shoot(LATER);
        rig.auth.set_away(true);
        rig.shoot(LATER);
        assert!(rig.shoot(LATER).pixels == with.pixels, "{name}");
    }
}

#[test]
fn the_caret_outlives_a_while_without_the_keyboard() {
    let _motion = isolate(State::DEFAULT);
    let left = Key::Named(key::Named::ArrowLeft);
    let left = IcedEvent::Keyboard(keyboard::Event::KeyPressed {
        key: left.clone(),
        modified_key: left,
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    let mut keyring = Rig::new(Surface::Keyring, PASSWORD_ID);
    keyring.event(0, password_prompt(":1.7", 1, ""));
    keyring.shoot(0);
    keyring.focus();
    for mut rig in [Rig::polkit(), keyring] {
        for text in ["1", "3"] {
            rig.send(LATER, &[digit(text)]);
        }
        rig.send(LATER, std::slice::from_ref(&left));
        rig.auth.set_away(true);
        rig.shoot(LATER + 1000);
        rig.auth.set_away(false);
        rig.shoot(LATER + 2000);
        rig.send(LATER + 2001, &[digit("2")]);
        let text = match rig.surface {
            Surface::Sheet(kind) => rig.auth.sheet(kind).pin(),
            _ => rig.auth.keyring().password(),
        };
        assert_eq!(text, "123", "{:?}", rig.surface);
    }
}

// The press itself can bring the keyboard back, and the line then goes before the release.
#[test]
fn a_click_acts_when_the_line_about_the_keyboard_changes_in_it() {
    let _motion = isolate(State::DEFAULT);
    let mut polkit = Rig::polkit();
    polkit.type_pin(LATER, "123456");
    let mut updates = updates_sheet();
    let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
    updates.auth.updates.connect(commands);
    let request = updates
        .auth
        .sheet(SheetKind::Updates)
        .request();
    updates.message(
        LATER,
        Message::Sheet(SheetMessage::Input(
            request,
            Secret::new("123456"),
        )),
    );
    let mut keyring = Rig::new(Surface::Keyring, PASSWORD_ID);
    keyring.event(0, password_prompt(":1.7", 1, ""));
    keyring.shoot(0);
    keyring.message(
        LATER,
        Message::Keyring(KeyringMessage::Password(1, Secret::new("pw"))),
    );
    let button = mouse::Button::Left;
    let press = IcedEvent::Mouse(mouse::Event::ButtonPressed(button));
    let release = IcedEvent::Mouse(mouse::Event::ButtonReleased(button));
    for (mut rig, at) in [(polkit, ARROW), (updates, UPDATES_ARROW), (keyring, KEYRING_CONTINUE)] {
        rig.requests.clear();
        rig.auth.set_away(true);
        rig.shoot(LATER);
        rig.cursor = mouse::Cursor::Available(at);
        rig.send(LATER + 10, std::slice::from_ref(&press));
        rig.auth.set_away(false);
        rig.shoot(LATER + 20);
        rig.send(LATER + 60, std::slice::from_ref(&release));
        let secret = match rig.surface {
            Surface::Sheet(kind) => rig.auth.sheet(kind).pin(),
            _ => rig.auth.keyring().password(),
        };
        assert_eq!(
            secret, "",
            "{:?}: one click sends it",
            rig.surface
        );
    }
    assert!(sent.try_recv().is_ok());
}
