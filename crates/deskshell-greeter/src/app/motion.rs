//! The greeter's shake, touch view and input, driven frame by frame with made-up instants.

use std::borrow::Cow;
use std::sync::Once;

use deskshell_auth::faillock::Status;
use deskshell_ui::anim::clock as instants;
use deskshell_ui::anim::motion::{State, isolate};
use deskshell_ui::lock::size;
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::subscription::{self, into_recipes};
use iced::advanced::{clipboard, mouse};
use iced::futures::FutureExt;
use iced::futures::executor::block_on;
use iced::window::RedrawRequest;
use iced::{Color, Pixels, Point, Size};
use iced_test::runtime::user_interface::{self, UserInterface};

use super::*;
use crate::flow::Session;
use crate::greetd::{AuthMessageType, ErrorType, Kind, Request, Response};

/// Narrow, so a frame is cheap, and wide enough for the content.
const WINDOW: Size = Size::new(720.0, 1080.0);
const WIDTH: usize = WINDOW.width as usize;
const LEFT: usize = (WIDTH - size::FIELD_WIDTH as usize) / 2;
/// The bottom of the clock, and of the box a step owns.
const STEP: std::ops::Range<usize> = 620..940;
/// Past the greeter's own fade, every shake and every step change.
const LATER: u32 = 2000;
const OUTPUT: u32 = 7;

struct Shot {
    redraw: RedrawRequest,
    messages: usize,
    pixels: Vec<u8>,
}

impl Shot {
    fn pixel(&self, x: usize, y: usize) -> &[u8] {
        let at = (y * WIDTH + x) * 4;
        &self.pixels[at..at + 4]
    }

    fn step(&self) -> &[u8] {
        &self.pixels[STEP.start * WIDTH * 4..STEP.end * WIDTH * 4]
    }

    /// How far the PIN field is from its place, told by the left edge of its middle row.
    fn shift(&self, row: usize) -> i32 {
        let edge = (0..WIDTH)
            .find(|&x| self.pixel(x, row) != self.pixel(0, row))
            .expect("the PIN field");
        edge as i32 - LEFT as i32
    }
}

struct Rig {
    greeter: Greeter,
    sent: mpsc::UnboundedReceiver<Outgoing>,
    surface: window::Id,
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    start: Instant,
    attempt: u64,
    row: usize,
}

fn load_fonts() {
    static FONTS: Once = Once::new();
    FONTS.call_once(|| {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
    });
}

impl Rig {
    fn new() -> Self {
        load_fonts();
        let users = vec![String::from("alice"), String::from("bob")];
        let session = Session {
            name: String::from("Hyprland"),
            command: vec![String::from("Hyprland")],
            env: Vec::new(),
        };
        let nowhere = PathBuf::from("/nonexistent");
        let (requests, sent) = mpsc::unbounded_channel();
        let boot = Boot {
            login: Ok(Flow::new(
                users.clone(),
                Some(users),
                session,
                None,
            )),
            wallpaper: None,
            host: String::from("deskshell-vm"),
            faillock: Arc::new(faillock::Config::default()),
            paths: Paths {
                config: nowhere.clone(),
                mappings: nowhere.clone(),
                hostname: nowhere.clone(),
                avatars: nowhere.clone(),
                cache: nowhere.clone(),
                markers: None,
                hidraw: nowhere.clone(),
                faillock_config: nowhere,
            },
            idle: idle::TIMEOUT,
            requests,
            replies: mpsc::unbounded_channel().1,
            hypr: None,
        };
        let (mut greeter, _) = Greeter::new(boot, wl_shell::channel().1);
        greeter.clock =
            Clock { date: String::from("Friday, 13 November"), time: String::from("07:05") };
        let surface = window::Id::unique();
        greeter.surfaces.push((surface, OUTPUT));
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        let mut rig = Self {
            greeter,
            sent,
            surface,
            renderer,
            cache: user_interface::Cache::new(),
            start: Instant::now(),
            attempt: 0,
            row: 0,
        };
        rig.shoot(0);
        let rest = rig.shoot(1000);
        let edge = |y: &usize| rest.pixel(LEFT, *y) != rest.pixel(0, *y);
        let first = STEP
            .clone()
            .find(edge)
            .expect("the field's left edge");
        rig.row = first + (first..).take_while(edge).count() / 2;
        rig
    }

    fn at(&self, ms: u32) -> Instant {
        self.start + Duration::from_millis(ms.into())
    }

    /// Updates the greeter and drops the tasks, so nothing outside runs.
    fn update(&mut self, ms: u32, message: Message) {
        let now = self.at(ms);
        instants::at(now, || drop(self.greeter.update(message)));
    }

    fn flow(&mut self, ms: u32, event: Event) {
        self.update(ms, Message::Flow(event));
    }

    fn view(&self) -> View {
        self.greeter
            .flow()
            .expect("a flow")
            .view()
    }

    fn reply(&mut self, ms: u32, kind: Kind, response: Response) {
        let reply = Reply { attempt: self.attempt, kind, result: Ok(response) };
        self.flow(ms, Event::Greetd(reply));
    }

    /// Types a PIN and sends it, up to PAM's prompt.
    fn send_pin(&mut self, ms: u32) {
        for digit in "123456".chars() {
            self.flow(ms, Event::Type(digit));
        }
        self.flow(ms, Event::Submit);
        self.reach_prompt(ms);
    }

    /// From a sent PIN up to PAM's prompt.
    fn reach_prompt(&mut self, ms: u32) {
        let check = self
            .greeter
            .flow()
            .and_then(Flow::pending_key_check)
            .expect("a key check");
        self.flow(ms, Event::KeyChecked { check, present: true });
        self.attempt += 1;
        let prompt = Response::AuthMessage {
            auth_message_type: AuthMessageType::Secret,
            auth_message: String::from("Please enter the PIN: "),
        };
        self.reply(ms, Kind::CreateSession, prompt);
        assert_eq!(self.view(), View::Checking);
    }

    /// What PAM gets for the PIN that was sent.
    fn answer(&mut self, ms: u32) -> String {
        self.reach_prompt(ms);
        let sent = std::iter::from_fn(|| self.sent.try_recv().ok());
        let answers: Vec<String> = sent
            .filter_map(|outgoing| match &outgoing.request {
                Request::PostAuthMessageResponse { response } => response
                    .as_ref()
                    .map(|pin| String::from_utf8_lossy(pin.as_bytes()).into_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(answers.len(), 1);
        answers.concat()
    }

    fn ask_for_touch(&mut self, ms: u32) {
        let info = Response::AuthMessage {
            auth_message_type: AuthMessageType::Info,
            auth_message: String::from("Please touch the FIDO authenticator."),
        };
        self.reply(ms, Kind::PostAuthMessageResponse, info);
        assert_eq!(self.view(), View::Touch);
    }

    fn refuse(&mut self, ms: u32) {
        let error = Response::Error {
            error_type: ErrorType::AuthError,
            description: String::from("Authentication failure"),
        };
        self.reply(ms, Kind::PostAuthMessageResponse, error);
        assert_eq!(self.view(), View::Wrong);
    }

    fn run(&mut self, ms: u32, events: &[iced::Event]) -> Shot {
        let now = self.at(ms);
        let cache = std::mem::take(&mut self.cache);
        let mut ui = instants::at(now, || {
            UserInterface::build(
                self.greeter.view(self.surface),
                WINDOW,
                cache,
                &mut self.renderer,
            )
        });
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            events,
            mouse::Cursor::Unavailable,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, .. } = state else {
            panic!("the widgets are outdated");
        };
        ui.draw(
            &mut self.renderer,
            &iced::Theme::Dark,
            &renderer::Style { text_color: Color::WHITE },
            mouse::Cursor::Unavailable,
        );
        self.cache = ui.into_cache();
        let size = Size::new(WINDOW.width as u32, WINDOW.height as u32);
        let pixels = self
            .renderer
            .screenshot(size, 1.0, view::BACKGROUND);
        Shot { redraw: redraw_request, messages: messages.len(), pixels }
    }

    /// One dispatch of the toolkit: the widgets see the whole batch, then the messages run.
    fn dispatch(&mut self, ms: u32, events: &[iced::Event]) -> usize {
        let arrow = Point::new(
            f32::midpoint(WINDOW.width, size::FIELD_WIDTH) - size::FIELD_HEIGHT / 2.0,
            self.row as f32,
        );
        let mut messages = Vec::new();
        let mut ui = UserInterface::build(
            self.greeter.view(self.surface),
            WINDOW,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let _ = ui.update(
            events,
            mouse::Cursor::Available(arrow),
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        self.cache = ui.into_cache();
        let count = messages.len();
        for message in messages {
            self.update(ms, message);
        }
        count
    }

    fn pin_len(&self) -> usize {
        self.greeter
            .flow()
            .expect("a flow")
            .pin_len()
    }

    fn shoot(&mut self, ms: u32) -> Shot {
        let redraw = iced::Event::Window(window::Event::RedrawRequested(self.at(ms)));
        self.run(ms, &[redraw])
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

    fn shift(&mut self, ms: u32) -> i32 {
        self.shoot(ms).shift(self.row)
    }
}

/// A greeter at rest whose touch view ends in a refusal at `ms`.
fn refused(ms: u32) -> Rig {
    let mut rig = Rig::new();
    rig.send_pin(1000);
    rig.ask_for_touch(1000);
    rig.shoot(1000);
    rig.shoot(ms - 1);
    rig.refuse(ms);
    rig
}

fn typed(text: &str) -> Vec<iced::Event> {
    text.chars()
        .map(|c| {
            let text: String = c.into();
            let key = Key::Character(text.as_str().into());
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: keyboard::key::Physical::Unidentified(
                    keyboard::key::NativeCode::Unidentified,
                ),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
                text: Some(text.as_str().into()),
                repeat: false,
            })
        })
        .collect()
}

/// The repeats of a key that stays down.
fn repeats(press: &iced::Event) -> Vec<iced::Event> {
    let mut press = press.clone();
    let iced::Event::Keyboard(keyboard::Event::KeyPressed { repeat, .. }) = &mut press else {
        unreachable!()
    };
    *repeat = true;
    vec![press; 9]
}

fn backspace() -> iced::Event {
    let mut event = typed("1").remove(0);
    if let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modified_key, text, .. }) =
        &mut event
    {
        *key = Key::Named(Named::Backspace);
        modified_key.clone_from(key);
        *text = None;
    }
    event
}

const CLICK: [iced::Event; 2] = [
    iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
    iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
];

fn difference(a: &[u8], b: &[u8]) -> f64 {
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

#[test]
fn a_wrong_pin_shakes_the_field_once() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    rig.send_pin(1000);
    rig.shoot(1000);
    assert_eq!(rig.shift(LATER), 0);
    rig.refuse(LATER);
    let shifts: Vec<i32> = (0..=100)
        .map(|frame| rig.shift(LATER + frame * 4))
        .collect();
    let reach = |swing: &[i32]| {
        (
            *swing.iter().min().unwrap(),
            *swing.iter().max().unwrap(),
        )
    };
    assert_eq!(reach(&shifts[..34]), (-8, 8));
    assert_eq!(reach(&shifts[34..67]), (-8, 8));
    assert_eq!(reach(&shifts[67..]), (-4, 4));
    assert_eq!((shifts[0], shifts[100]), (0, 0));

    // The error stays, and every other message builds it again.
    for tick in 1..6 {
        let ms = LATER + 400 + tick * 100;
        let status = Status { known: true, failures: 1, attempts_left: Some(2), locked: None };
        rig.flow(
            ms,
            Event::Faillock { user: String::from("alice"), status },
        );
        rig.update(ms, Message::KeyPoll);
        let shot = rig.shoot(ms);
        assert_eq!(shot.shift(rig.row), 0);
        assert_eq!(shot.redraw, RedrawRequest::Wait);
        assert_eq!(rig.view(), View::Wrong);
    }
}

#[test]
fn a_second_wrong_pin_redraws_and_shakes_again() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = refused(LATER);
    rig.shoot(LATER);
    assert_eq!(rig.shift(LATER + 123), -8);
    let shown = rig.greeter.visible_state();
    let again = LATER + 130;
    rig.send_pin(again);
    rig.refuse(again);
    assert_ne!(
        rig.greeter.visible_state(),
        shown,
        "the same error text, and still a frame"
    );
    rig.shoot(again);
    assert_eq!(rig.shift(again + 33), -8);
    assert_ne!(rig.shift(again + 366), 0);
    let end = rig.shoot(again + 400);
    assert_eq!(
        (end.shift(rig.row), end.redraw),
        (0, RedrawRequest::Wait)
    );
}

#[test]
fn another_user_does_not_get_the_shake() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = refused(LATER);
    rig.shoot(LATER);
    assert_eq!(rig.shift(LATER + 123), -8);
    rig.flow(LATER + 123, Event::SelectUser(1));
    assert_eq!(rig.shift(LATER + 123), 0);
}

#[test]
fn the_touch_view_fades_through_over_the_opaque_backdrop() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    rig.send_pin(1000);
    rig.shoot(1000);
    let form = rig.shoot(LATER);
    rig.ask_for_touch(LATER);
    let first = rig.shoot(LATER);
    assert!(
        first.step() == form.step(),
        "it starts from the picture before"
    );
    let half = rig.shoot(LATER + 45);
    let faint = rig.around(LATER + 90);
    let empty = rig.shoot(LATER + 90);
    let back = empty.pixel(0, STEP.start);
    assert!(
        empty
            .step()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel == back)
    );
    for shot in faint {
        assert!(
            near(shot.step(), empty.step()),
            "a piece does not fade"
        );
    }
    let share = difference(half.step(), empty.step()) / difference(form.step(), empty.step());
    assert!((0.45..0.55).contains(&share), "{share}");
    let touch = rig.shoot(LATER + 230);
    assert!(touch.step() != empty.step());

    let end = LATER + 1000;
    let before = rig.shoot(end);
    rig.refuse(end);
    let first_back = rig.shoot(end);
    assert!(first_back.step() == before.step());
    let faint = rig.around(end + 90);
    for shot in faint {
        assert!(
            near(shot.step(), empty.step()),
            "a piece does not fade"
        );
    }
    let empty_back = rig.shoot(end + 90);
    assert!(empty_back.step() == empty.step());
    let wrong = rig.shoot(end + 700);
    assert_eq!(wrong.redraw, RedrawRequest::Wait);
    let clock = |shot: &Shot| shot.pixels[..STEP.start * WIDTH * 4].to_vec();
    for shot in [&form, &first, &half, &empty, &touch, &before, &first_back, &empty_back, &wrong] {
        assert!(
            shot.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == u8::MAX)
        );
        assert!(clock(shot) == clock(&form), "only the step fades");
    }
}

#[test]
fn typing_and_submit_work_in_the_middle_of_both() {
    let _motion = isolate(State::DEFAULT);
    for ms in [0, 45, 89, 123, 300] {
        let mut rig = refused(LATER);
        rig.shoot(LATER);
        rig.shoot(LATER + ms);
        while rig.sent.try_recv().is_ok() {}
        rig.send_pin(LATER + ms);
        let requests: Vec<Request> = std::iter::from_fn(|| rig.sent.try_recv().ok())
            .map(|outgoing| outgoing.request)
            .collect();
        assert!(
            requests
                .iter()
                .any(|request| matches!(request, Request::PostAuthMessageResponse { .. })),
            "{ms} ms"
        );
    }
    let mut rest = refused(LATER);
    rest.shoot(LATER);
    rest.shoot(LATER + 700);
    rest.flow(LATER + 700, Event::Type('7'));
    let typed = rest.shoot(LATER + 700);
    let mut rig = refused(LATER);
    rig.shoot(LATER);
    rig.flow(LATER + 45, Event::Type('7'));
    assert!(
        rig.shoot(LATER + 45).step() == typed.step(),
        "the field and its dot show whole in the frame of the key"
    );
}

#[test]
fn the_motion_sends_no_messages() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = refused(LATER);
    let shown = rig.greeter.visible_state();
    for frame in 0..98 {
        let shot = rig.shoot(LATER + frame * 5);
        assert_eq!(shot.messages, 0);
        assert_eq!(shot.redraw, RedrawRequest::NextFrame, "{frame}");
    }
    assert_eq!(rig.greeter.visible_state(), shown);
}

#[test]
fn a_blanked_output_shows_the_end_in_its_first_frame() {
    let _motion = isolate(State::DEFAULT);
    let mut rest = refused(LATER);
    rest.shoot(LATER);
    let rest = rest.shoot(LATER + 700);
    let mut rig = refused(LATER);
    rig.run(LATER, &[]);
    let first = rig.shoot(LATER + 60_000);
    assert_eq!(first.redraw, RedrawRequest::Wait);
    assert!(first.pixels == rest.pixels);
}

#[test]
fn motion_off_changes_the_view_in_one_frame() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        let mut rig = refused(LATER);
        for ms in [0, 33, 90, 123] {
            let shot = rig.shoot(LATER + ms);
            assert_eq!(
                (shot.shift(rig.row), shot.redraw),
                (0, RedrawRequest::Wait)
            );
        }
    }
}

#[test]
fn each_surface_shakes_in_its_own_output_s_pixels() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let output = |id, logical| Output {
        id,
        name: Some("TEST-1"),
        logical: Some(logical),
        mode: Some((2560, 1440)),
    };
    assert_eq!(rig.greeter.scale_factor(rig.surface), 1.0);
    drop(
        rig.greeter
            .output_added(&output(OUTPUT, (2048, 1152))),
    );
    drop(
        rig.greeter
            .output_added(&output(OUTPUT + 1, (1280, 720))),
    );
    let [(first, OUTPUT), (second, _)] = rig.greeter.surfaces[..] else {
        panic!("one surface for each output");
    };
    assert_eq!(first, rig.surface);
    assert_eq!(rig.greeter.scale_factor(first), 1.25);
    assert_eq!(rig.greeter.scale_factor(second), 2.0);
    assert_eq!(
        rig.greeter
            .scale_factor(window::Id::unique()),
        1.0
    );

    // A pixel of a quarter is 4 px wide, so the shift tells whose scale the field takes.
    rig.greeter
        .follow_scale(&output(OUTPUT, (10_240, 5760)));
    assert_eq!(rig.greeter.scale_factor(first), 0.25);
    assert_eq!(rig.greeter.scale_factor(second), 2.0);
    rig.send_pin(LATER);
    rig.shoot(LATER);
    rig.refuse(LATER + 10);
    let shifts: Vec<i32> = (0..=100)
        .map(|frame| rig.shift(LATER + 10 + frame * 4))
        .collect();
    assert!(
        shifts
            .iter()
            .all(|shift| shift % 4 == 0),
        "{shifts:?}"
    );
    assert!(shifts.contains(&-8));

    rig.greeter.output_removed(OUTPUT);
    assert_eq!(rig.greeter.scale_factor(first), 1.0);
    assert_eq!(rig.greeter.scales, [(OUTPUT + 1, 2.0)]);
}

#[test]
fn a_click_after_digits_sends_them_all() {
    let _motion = isolate(State::DEFAULT);
    for before in ["", "123"] {
        let mut rig = Rig::new();
        rig.dispatch(1000, &typed(before));
        // One read of the socket. exwlshellev hands the click out after the digits.
        rig.dispatch(1000, &typed("456"));
        rig.dispatch(1000, &CLICK);
        assert_eq!(rig.answer(1000), format!("{before}456"));
    }
}

#[test]
fn a_long_batch_of_keys_arrives_whole_and_in_order() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let mut batch = typed(&"1234567890".repeat(20));
    let count = rig.dispatch(1000, &batch);
    assert_eq!(count, 200);
    rig.flow(1000, Event::Clear);
    batch.truncate(24);
    rig.dispatch(1000, &batch);
    rig.flow(1000, Event::Submit);
    assert_eq!(rig.answer(1000), "123456789012345678901234");
}

#[test]
fn a_held_key_types_one_digit_and_only_backspace_repeats() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let digit = typed("1");
    rig.dispatch(1000, &digit);
    rig.dispatch(1000, &repeats(&digit[0]));
    assert_eq!(rig.pin_len(), 1);
    rig.dispatch(1000, &typed("23456"));
    rig.dispatch(1000, &[backspace()]);
    rig.dispatch(1000, &repeats(&backspace()));
    assert_eq!(rig.pin_len(), 0);
}

#[test]
fn a_key_held_to_wake_the_screen_types_nothing() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = blanked();
    let digit = typed("1");
    rig.dispatch(1000, &digit);
    rig.dispatch(1000, &repeats(&digit[0]));
    assert_eq!(rig.pin_len(), 0);
    rig.dispatch(1000, &digit);
    assert_eq!(rig.pin_len(), 1, "the next press counts");
}

/// `event::listen_with` beside `on_input` would type each digit twice.
#[test]
fn no_subscription_takes_input_a_second_time() {
    let _motion = isolate(State::DEFAULT);
    let rig = Rig::new();
    // iced's timers need one.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _runtime = runtime.enter();
    for recipe in into_recipes(rig.greeter.subscription()) {
        let mut events = typed("1");
        events.extend(CLICK);
        events.push(iced::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::ORIGIN,
        }));
        let events: Vec<_> = events
            .into_iter()
            .map(|event| subscription::Event::Interaction {
                window: rig.surface,
                event,
                status: iced::event::Status::Ignored,
            })
            .collect();
        let listening = Arc::new(());
        let held = Arc::clone(&listening);
        let mut messages = recipe.stream(
            stream::iter(events)
                .inspect(move |_| _ = &held)
                .boxed(),
        );
        // The other streams drop the events at once. They ask the system, so they never run.
        if Arc::strong_count(&listening) == 2 {
            assert!(matches!(
                messages.next().now_or_never(),
                Some(None)
            ));
        }
    }
}

/// A greeter whose screen went dark.
fn blanked() -> Rig {
    let mut rig = Rig::new();
    rig.greeter.idle = Idle::new(Duration::ZERO, rig.start, true);
    rig.update(1000, Message::IdleFire);
    rig.update(1000, Message::BlankDone(true));
    assert_eq!(rig.greeter.idle.screen(), idle::Screen::Off);
    rig
}

#[test]
fn what_wakes_the_screen_first_decides_about_the_next_key() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = blanked();
    rig.dispatch(1000, &typed("12"));
    assert_eq!(rig.pin_len(), 1, "the first key only wakes");

    let mut batch = CLICK.to_vec();
    batch.extend(typed("12"));
    let mut rig = blanked();
    rig.dispatch(1000, &batch);
    assert_eq!(
        rig.pin_len(),
        2,
        "the click woke the screen, so no key is lost"
    );
}
