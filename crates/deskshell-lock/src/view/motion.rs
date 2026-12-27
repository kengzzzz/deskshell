//! The lock's shake, touch view and places, driven frame by frame with made-up instants.

use std::assert_matches;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::{Once, OnceLock};
use std::time::{Duration, Instant};

use deskshell_auth::flow::Event as FlowEvent;
use deskshell_auth::touch::TouchState;
use deskshell_auth::worker::{Outcome, ToParent};
use deskshell_ui::anim::clock as instants;
use deskshell_ui::anim::motion::{State, isolate};
use deskshell_ui::fonts;
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless, Renderer as _};
use iced::advanced::widget::Tree;
use iced::advanced::{Layout, Shell, clipboard, layout, mouse};
use iced::widget::image::Handle;
use iced::window::{self, RedrawRequest};
use iced::{Event, Pixels, Rectangle, Size};
use tokio::sync::{mpsc, watch};

use super::*;
use crate::app::{Boot, Output};
use crate::attempt::Attempts;
use crate::driver::{Effect, Input};
use crate::polls::Feed;

/// Narrow, so a frame is cheap, and wide enough for the content.
const WINDOW: Size = Size::new(720.0, 1080.0);
const WIDTH: usize = WINDOW.width as usize;
/// Past the lock's own fade, every shake and every step change.
const LATER: u32 = 2000;
const LEFT: usize = (WIDTH - CONTENT_WIDTH as usize) / 2;
/// The bottom of the clock.
const CONTENT_TOP: usize = 620;

struct Shot {
    redraw: RedrawRequest,
    messages: Vec<Message>,
    pixels: Vec<u8>,
}

struct Rig {
    window: Size,
    lock: Lock,
    renderer: iced::Renderer,
    tree: Tree,
    start: Instant,
    _runtime: tokio::runtime::Runtime,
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
        Self::on(WINDOW)
    }

    fn on(window: Size) -> Self {
        load_fonts();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let renderer = runtime
            .block_on(iced::Renderer::new(
                fonts::PLEX,
                Pixels(16.0),
                Some("tiny-skia"),
            ))
            .expect("a tiny-skia renderer");
        let (_, shell_events) = iced_exwlshell::shell::channel();
        let (reports_sender, reports) = mpsc::unbounded_channel();
        let user = String::from("alice");
        let start = Instant::now();
        let mut lock = Lock::new(Boot {
            theme: Theme::default(),
            shell_events,
            faillock: polls::Faillock { config: Config::default(), user: user.clone() },
            touch: Feed::new(watch::channel(TouchState::default()).1),
            hypr: None,
            attempts: Attempts::new(runtime.handle().clone(), None, reports_sender),
            reports: Feed::new(reports),
            user,
            started: start,
        });
        lock.clock =
            clock::Clock { time: String::from("12:34"), date: String::from("Friday 1 May") };
        let mut rig =
            Self { window, lock, renderer, tree: Tree::empty(), start, _runtime: runtime };
        rig.shoot(0);
        rig.shoot(1000);
        rig
    }

    fn at(&self, ms: u32) -> Instant {
        self.start + Duration::from_millis(ms.into())
    }

    /// The driver's answer to an event, with no effect run, so no worker ever starts.
    fn flow(&mut self, ms: u32, event: FlowEvent) -> Vec<Effect> {
        let now = self.at(ms);
        instants::at(now, || self.lock.handle(Input::Flow(event)))
    }

    /// Types a PIN and sends it, up to the worker's prompt.
    fn send_pin(&mut self, ms: u32, pin: &str) -> u64 {
        for digit in pin.chars() {
            self.flow(ms, FlowEvent::Type(digit));
        }
        self.flow(ms, FlowEvent::Submit);
        let effects = self.flow(ms, FlowEvent::KeyChecked(true));
        let [Effect::StartPam { attempt }] = effects[..] else {
            panic!("expected StartPam, got {effects:?}");
        };
        let text = String::from("Please enter the PIN: ");
        self.flow(
            ms,
            FlowEvent::Worker { attempt, message: ToParent::Prompt { echo: false, text } },
        );
        attempt
    }

    fn ask_for_touch(&mut self, ms: u32, attempt: u64) {
        let text = String::from("Please touch the FIDO authenticator.");
        self.flow(
            ms,
            FlowEvent::Worker { attempt, message: ToParent::Info(text) },
        );
        assert_eq!(self.lock.driver.flow().view(), View::Touch);
    }

    fn refuse(&mut self, ms: u32, attempt: u64) {
        let outcome = Outcome::Failure { code: 7, message: String::from("Authentication failure") };
        self.flow(
            ms,
            FlowEvent::Worker { attempt, message: ToParent::Done(outcome) },
        );
        assert_eq!(self.lock.driver.flow().view(), View::Wrong);
    }

    /// The rebuild a message brings, and the frame if one comes.
    fn run(&mut self, ms: u32, events: &[Event]) -> Shot {
        let now = self.at(ms);
        let viewport = Rectangle::with_size(self.window);
        let mut root = view(&self.lock);
        let node = instants::at(now, || {
            self.tree.diff(root.as_widget());
            root.as_widget_mut().layout(
                &mut self.tree,
                &self.renderer,
                &layout::Limits::new(Size::ZERO, self.window),
            )
        });
        let mut messages = Vec::new();
        let mut redraw = RedrawRequest::Wait;
        for event in events {
            let mut shell = Shell::new(&mut messages);
            root.as_widget_mut().update(
                &mut self.tree,
                event,
                Layout::new(&node),
                mouse::Cursor::Unavailable,
                &self.renderer,
                &mut clipboard::Null,
                &mut shell,
                &viewport,
            );
            redraw = redraw.min(shell.redraw_request());
            assert!(!shell.is_layout_invalid() || matches!(event, Event::Window(_)));
        }
        let node = root.as_widget_mut().layout(
            &mut self.tree,
            &self.renderer,
            &layout::Limits::new(Size::ZERO, self.window),
        );
        self.renderer.reset(viewport);
        root.as_widget().draw(
            &self.tree,
            &mut self.renderer,
            &iced::Theme::Dark,
            &renderer::Style { text_color: Color::WHITE },
            Layout::new(&node),
            mouse::Cursor::Unavailable,
            &viewport,
        );
        drop(root);
        let pixels = self.picture(1.0);
        Shot { redraw, messages, pixels }
    }

    /// The last frame on an output of this scale.
    fn picture(&mut self, scale: f32) -> Vec<u8> {
        let size = Size::new(
            (self.window.width * scale).round() as u32,
            (self.window.height * scale).round() as u32,
        );
        self.renderer
            .screenshot(size, scale, BACKDROP)
    }

    fn shoot(&mut self, ms: u32) -> Shot {
        let redraw = Event::Window(window::Event::RedrawRequested(self.at(ms)));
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
}

fn near(a: &[u8], b: &[u8]) -> bool {
    a.iter()
        .zip(b)
        .all(|(a, b)| a.abs_diff(*b) <= 1)
}

impl Shot {
    fn pixel(&self, x: usize, y: usize) -> &[u8] {
        let at = (y * WIDTH + x) * 4;
        &self.pixels[at..at + 4]
    }

    /// The first column with something in it on the PIN field's middle row.
    fn field(&self) -> Option<usize> {
        let y = field_row();
        (0..WIDTH).find(|&x| self.pixel(x, y) != self.pixel(0, y))
    }

    /// How far the field is from its place.
    fn shift(&self) -> i32 {
        self.field().expect("the PIN field") as i32 - LEFT as i32
    }

    /// Everything under the clock, which is what a step owns.
    fn step(&self) -> &[u8] {
        &self.pixels[CONTENT_TOP * WIDTH * 4..(CONTENT_TOP + CONTENT_HEIGHT as usize) * WIDTH * 4]
    }

    fn clock(&self) -> &[u8] {
        &self.pixels[..CONTENT_TOP * WIDTH * 4]
    }

    fn is_opaque(&self) -> bool {
        self.pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == u8::MAX)
    }
}

/// The avatar and the gap above the field are 88 px, and the field is 64 px high.
fn field_row() -> usize {
    static ROW: OnceLock<usize> = OnceLock::new();
    *ROW.get_or_init(|| {
        let mut rig = Rig::new();
        let shot = rig.shoot(LATER);
        let edge = |y: &usize| shot.pixel(LEFT, *y) != shot.pixel(0, *y);
        let first = (CONTENT_TOP..WINDOW.height as usize)
            .find(edge)
            .expect("the field's left edge");
        let rows = (first..).take_while(edge).count();
        first + rows / 2
    })
}

fn difference(a: &[u8], b: &[u8]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| f64::from(a.abs_diff(*b)))
        .sum()
}

/// A lock at rest whose touch view ends in a refusal at `ms`.
fn refused(ms: u32) -> Rig {
    let mut rig = Rig::new();
    let attempt = rig.send_pin(1000, "123456");
    rig.ask_for_touch(1000, attempt);
    rig.shoot(1000);
    rig.shoot(ms - 1);
    rig.refuse(ms, attempt);
    rig
}

#[test]
fn a_wrong_pin_shakes_the_field_once() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let attempt = rig.send_pin(1000, "123456");
    rig.shoot(1000);
    rig.shoot(LATER);
    rig.refuse(LATER, attempt);
    let shifts: Vec<i32> = (0..=100)
        .map(|frame| rig.shoot(LATER + frame * 4).shift())
        .collect();
    let reach = |range: Range<usize>| {
        let swing = &shifts[range];
        (
            *swing.iter().min().unwrap(),
            *swing.iter().max().unwrap(),
        )
    };
    assert_eq!(reach(0..34), (-8, 8));
    assert_eq!(reach(34..67), (-8, 8));
    assert_eq!(reach(67..101), (-4, 4));
    assert_eq!((shifts[0], shifts[100]), (0, 0));

    // The error stays, and faillock, the clock and the notifications build it again.
    for tick in 1..6 {
        let ms = LATER + 400 + tick * 100;
        let status = Status { known: true, failures: 1, attempts_left: Some(2), locked: None };
        rig.flow(ms, FlowEvent::Faillock(status));
        rig.flow(ms, FlowEvent::KeyChecked(true));
        let shot = rig.shoot(ms);
        assert_eq!(shot.shift(), 0);
        assert_eq!(shot.redraw, RedrawRequest::Wait);
        assert_eq!(rig.lock.driver.flow().view(), View::Wrong);
    }
}

#[test]
fn a_refusal_after_the_touch_view_shakes_when_the_field_comes_back() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = refused(LATER);
    rig.shoot(LATER);
    assert_eq!(rig.shoot(LATER + 90).field(), None);
    assert_eq!(rig.shoot(LATER + 123).shift(), -8);
    assert_eq!(rig.shoot(LATER + 490).shift(), 0);
}

#[test]
fn a_second_wrong_pin_shakes_again_and_ends_at_rest() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let first = rig.send_pin(1000, "123456");
    rig.shoot(1000);
    rig.shoot(LATER);
    rig.refuse(LATER, first);
    rig.shoot(LATER);
    let before = rig.shoot(LATER + 33).shift();
    assert_eq!(before, -8);
    let second = rig.send_pin(LATER + 33, "654321");
    assert_ne!(first, second, "the next attempt starts mid-shake");
    let again = LATER + 40;
    rig.refuse(again, second);
    let mut last = rig.shoot(again).shift();
    for frame in 0..=100 {
        let shift = rig.shoot(again + frame * 4).shift();
        assert!((shift - last).abs() <= 3, "{last} to {shift}");
        last = shift;
    }
    assert_eq!(last, 0);
    assert_eq!(rig.shoot(again + 400).redraw, RedrawRequest::Wait);
}

#[test]
fn typing_ends_the_fade_and_not_the_shake() {
    let _motion = isolate(State::DEFAULT);
    let mut rest = refused(LATER);
    rest.shoot(LATER);
    rest.shoot(LATER + 700);
    rest.flow(LATER + 700, FlowEvent::Type('7'));
    let typed = rest.shoot(LATER + 700);
    for ms in [0, 1, 45, 89] {
        let mut rig = refused(LATER);
        rig.shoot(LATER);
        rig.shoot(LATER + ms);
        rig.flow(LATER + ms, FlowEvent::Type('7'));
        assert_eq!(rig.lock.driver.flow().pin_len(), 1);
        assert!(
            rig.shoot(LATER + ms).step() == typed.step(),
            "{ms} ms: the field and its dot show whole in the frame of the key"
        );
    }
    let mut rig = refused(LATER);
    rig.shoot(LATER);
    rig.shoot(LATER + 123);
    rig.flow(LATER + 123, FlowEvent::Type('7'));
    assert_eq!(rig.shoot(LATER + 123).shift(), -8);
    assert_eq!(
        rig.flow(LATER + 123, FlowEvent::Submit),
        [Effect::CheckKey]
    );
}

#[test]
fn the_touch_view_fades_through_over_the_opaque_backdrop() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let attempt = rig.send_pin(1000, "123456");
    rig.shoot(1000);
    let form = rig.shoot(LATER);
    rig.ask_for_touch(LATER, attempt);
    let first = rig.shoot(LATER);
    assert!(
        first.step() == form.step(),
        "it starts from the picture before"
    );
    let half = rig.shoot(LATER + 45);
    let faint = rig.around(LATER + 90);
    let empty = rig.shoot(LATER + 90);
    let back = empty.pixel(0, CONTENT_TOP);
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
    let rising = rig.shoot(LATER + 160);
    let touch = rig.shoot(LATER + 230);
    let share = difference(rising.step(), empty.step()) / difference(touch.step(), empty.step());
    assert!((0.4..0.6).contains(&share), "{share}");

    let end = LATER + 1000;
    let before = rig.shoot(end);
    rig.refuse(end, attempt);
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
    assert_eq!(wrong.shift(), 0);
    assert_eq!(wrong.redraw, RedrawRequest::Wait);
    for shot in
        [&form, &first, &half, &empty, &rising, &touch, &before, &first_back, &empty_back, &wrong]
    {
        assert!(shot.is_opaque());
        assert!(
            shot.clock() == form.clock(),
            "only the step fades"
        );
    }
}

#[test]
fn the_motion_sends_no_messages() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = refused(LATER);
    for frame in 0..98 {
        let shot = rig.shoot(LATER + frame * 5);
        assert!(shot.messages.is_empty());
        assert_eq!(shot.redraw, RedrawRequest::NextFrame, "{frame}");
    }
}

#[test]
fn an_output_that_was_off_shows_the_end_in_its_first_frame() {
    let _motion = isolate(State::DEFAULT);
    let mut rest = refused(LATER);
    rest.shoot(LATER);
    let rest = rest.shoot(LATER + 700);

    let mut rig = refused(LATER);
    rig.run(LATER, &[]);
    let first = rig.shoot(LATER + 60_000);
    assert_eq!(first.shift(), 0);
    assert_eq!(first.redraw, RedrawRequest::Wait);
    assert!(first.pixels == rest.pixels);
}

#[test]
fn motion_off_changes_the_view_in_one_frame() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        let mut rig = Rig::new();
        let attempt = rig.send_pin(1000, "123456");
        rig.shoot(1000);
        rig.shoot(LATER);
        rig.ask_for_touch(LATER, attempt);
        assert_eq!(
            rig.shoot(LATER)
                .field()
                .map(|x| x > LEFT + 100),
            Some(true)
        );
        rig.refuse(LATER + 10, attempt);
        for ms in [10, 43, 100, 133] {
            let shot = rig.shoot(LATER + ms);
            assert_eq!(
                (shot.shift(), shot.redraw),
                (0, RedrawRequest::Wait)
            );
        }
    }
}

#[test]
fn the_wallpaper_loads_when_an_output_comes_after_the_lock() {
    let mut rig = Rig::new();
    let output = |id, size| Output::new(id, 1, Some(size), Some(size));
    let picture = || Some(Handle::from_rgba(1, 1, vec![0; 4]));

    rig.lock
        .output_changed(output(1, (1920, 1080)));
    assert_eq!(rig.lock.wallpaper_due(), None, "not locked yet");
    rig.lock.output_removed(1);
    rig.lock.locked = true;
    assert_eq!(rig.lock.wallpaper_due(), None, "no output");
    rig.lock
        .output_changed(output(1, (0, 0)));
    assert_eq!(rig.lock.wallpaper_due(), None, "no size");

    rig.lock
        .output_changed(output(1, (1920, 1080)));
    assert_eq!(rig.lock.wallpaper_due(), Some((1920, 1080)));
    assert_eq!(rig.lock.wallpaper_due(), None, "asked already");
    rig.lock
        .output_changed(output(2, (3440, 1440)));
    assert_eq!(rig.lock.wallpaper_due(), Some((3440, 1440)));

    let _ = rig
        .lock
        .update(Message::Wallpaper((1920, 1080), picture()));
    assert!(
        rig.lock.wallpaper.is_none(),
        "a late picture for the old size"
    );
    let _ = rig
        .lock
        .update(Message::Wallpaper((3440, 1440), picture()));
    assert!(rig.lock.wallpaper.is_some());
}

#[test]
fn the_shake_follows_the_outputs_scales() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let output = |id, logical| Output::new(id, 2, Some(logical), Some((2560, 1440)));
    rig.lock
        .output_changed(output(1, (2048, 1152)));
    assert_eq!(rig.lock.scale_factor, 1.25);
    rig.lock
        .output_changed(output(2, (2560, 1440)));
    assert_eq!(
        rig.lock.scale_factor, 0.25,
        "whole on 1.25 and on 1"
    );
    rig.lock
        .output_changed(output(1, (1280, 720)));
    assert_eq!(
        rig.lock.scale_factor, 1.0,
        "output 1 changed to 2"
    );
    rig.lock
        .output_changed(output(1, (1600, 900)));
    assert_eq!(rig.lock.scale_factor, 0.2, "and to 1.6");

    let shake = |rig: &mut Rig, ms: u32| -> Vec<i32> {
        let attempt = rig.send_pin(ms, "123456");
        rig.shoot(ms);
        rig.refuse(ms + 10, attempt);
        (0..=100)
            .map(|frame| rig.shoot(ms + 10 + frame * 4).shift())
            .collect()
    };
    let steps = shake(&mut rig, LATER);
    assert!(
        steps
            .iter()
            .all(|shift| [-5, 0, 5].contains(shift)),
        "{steps:?}"
    );
    assert!(steps.contains(&5));
    rig.lock.output_removed(1);
    assert_eq!(rig.lock.scale_factor, 1.0);
    assert!(shake(&mut rig, 2 * LATER).contains(&8));
}

#[test]
fn a_success_unlocks_in_the_middle_of_a_fade() {
    let _motion = isolate(State::DEFAULT);
    let mut rig = Rig::new();
    let attempt = rig.send_pin(LATER, "123456");
    rig.ask_for_touch(LATER, attempt);
    rig.shoot(LATER);
    rig.shoot(LATER + 20);
    let done = ToParent::Done(Outcome::Success);
    let effects = rig.flow(
        LATER + 20,
        FlowEvent::Worker { attempt, message: done },
    );
    assert_eq!(effects, [Effect::Finish { attempt }]);
    let finished = Input::Finished { attempt, outcome: Outcome::Success };
    assert_matches!(
        rig.lock.handle(finished)[..],
        [Effect::Unlock { .. }]
    );
    assert_eq!(
        rig.lock.failure.at(),
        None,
        "no shake for a right PIN"
    );
}

/// The rows of each piece from the top down, told apart by the blank rows between them.
fn pieces(pixels: &[u8], width: usize) -> Vec<Range<usize>> {
    let mut pieces: Vec<Range<usize>> = Vec::new();
    let mut blank = true;
    for (y, row) in pixels
        .chunks_exact(width * 4)
        .enumerate()
    {
        let empty = row
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel == &row[..4]);
        match pieces.last_mut() {
            Some(piece) if !empty && !blank => piece.end = y + 1,
            _ if !empty => pieces.push(y..y + 1),
            _ => {}
        }
        blank = empty;
    }
    pieces
}

/// The date, the clock, the avatar or the ring, the field or the title, the line under it, and the
/// chips with the layout warning, in logical pixels.
fn places(window: Size, scale: f32, touch: bool) -> Vec<Range<f32>> {
    let mut rig = Rig::on(window);
    rig.lock.notifications = Some(String::from("12"));
    rig.lock
        .handle(Input::Layout("Thai".into()));
    let attempt = rig.send_pin(1000, "123456");
    if touch {
        rig.ask_for_touch(1000, attempt);
    } else {
        let status = Status { known: true, failures: 1, attempts_left: Some(2), locked: None };
        rig.lock.texts = Texts::new(&status, &Config::default(), 0);
        rig.refuse(1000, attempt);
    }
    rig.shoot(1000);
    // Two whole pulses of the ring.
    rig.shoot(1000 + 2800);
    let pixels = rig.picture(scale);
    pieces(&pixels, (window.width * scale).round() as usize)
        .into_iter()
        .map(|rows| rows.start as f32 / scale..rows.end as f32 / scale)
        .collect()
}

#[test]
fn every_piece_is_whole_on_a_short_output() {
    let _motion = isolate(State::DEFAULT);
    for touch in [false, true] {
        let whole = places(Size::new(1920.0, 1080.0), 1.0, touch);
        assert_eq!(whole.len(), 6, "{whole:?}");
        for (width, height, scale) in [
            (1920.0, 1080.0, 1.0),
            (1280.0, 720.0, 1.0),
            (1280.0, 720.0, 1.5),
            (1280.0, 600.0, 1.0),
            (1280.0, 600.0, 1.25),
            (960.0, 600.0, 2.0),
        ] {
            let places = places(Size::new(width, height), scale, touch);
            let at = format!("{width}x{height} at {scale}, touch {touch}: {places:?}");
            let [date, clock, picture, .., line, chips] = &places[..] else {
                panic!("{at}");
            };
            assert_eq!(places.len(), whole.len(), "{at}");
            for (piece, whole) in places.iter().zip(&whole).skip(2) {
                let (high, full) = (piece.end - piece.start, whole.end - whole.start);
                assert!((high - full).abs() <= 2.0, "{at}");
            }
            assert!(date.start >= 48.0, "{at}");
            assert!(clock.start - date.end >= 8.0, "{at}");
            assert!(picture.start - clock.end >= 16.0, "{at}");
            assert!(chips.start - line.end >= 8.0, "{at}");
            assert!(
                (chips.end - (height - MARGIN)).abs() <= 1.0,
                "{at}"
            );
        }
    }
}

/// The height of a 1080p output at scale 1.25.
#[test]
fn only_the_empty_top_shrinks_at_864_px() {
    let _motion = isolate(State::DEFAULT);
    for touch in [false, true] {
        let tall = places(Size::new(1920.0, 1080.0), 1.0, touch);
        let short = places(Size::new(1536.0, 864.0), 1.0, touch);
        let at = format!("touch {touch}: {tall:?} to {short:?}");
        assert_eq!(short.len(), tall.len(), "{at}");
        let up = tall[0].start - short[0].start;
        assert!(up > 0.0 && short[0].start >= 48.0, "{at}");
        let (chips, rest) = short.split_last().expect("the chips");
        for (short, tall) in rest.iter().zip(&tall) {
            let moved = tall.start - up..tall.end - up;
            assert_eq!(*short, moved, "{at}");
        }
        assert!(
            chips.start - rest[rest.len() - 1].end >= 8.0,
            "{at}"
        );
    }
}
