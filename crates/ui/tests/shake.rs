//! The shake of a refused field, driven at made-up instants as iced_exwlshell drives a surface.

use std::time::{Duration, Instant};

use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{self, State, isolate};
use deskshell_ui::shake::{Failure, SHAKE, common_scale, output_scale};
use deskshell_ui::{fade_through, fonts, shake, text_input};
use iced::advanced::input_method::InputMethod;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{clipboard, mouse};
use iced::keyboard::{self, Key, key};
use iced::widget::{Space, container, mouse_area};
use iced::window::{self, RedrawRequest};
use iced::{Background, Color, Element, Event, Length, Pixels, Point, Rectangle, Size};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const SIZE: Size = Size::new(200.0, 60.0);
const LEFT: f32 = 20.0;
const FIELD: Id = Id::new("field");
const WALL: Color = Color::from_rgb8(25, 25, 25);
const PLATE: Color = Color::from_rgb8(50, 50, 200);

#[derive(Debug, Clone, PartialEq)]
enum Message {
    Pressed,
    Typed(String),
}

fn placed(
    field: Element<'_, Message>,
    since: Option<Instant>,
    scale_factor: f32,
) -> Element<'_, Message> {
    container(shake(field, since).scale_factor(scale_factor))
        .padding(LEFT)
        .into()
}

fn plate() -> Element<'static, Message> {
    let plate = container(Space::new())
        .id(FIELD)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(PLATE)),
            ..container::Style::default()
        });
    mouse_area(plate)
        .on_press(Message::Pressed)
        .into()
}

fn typed(value: &str) -> Element<'_, Message> {
    container(
        text_input("", value)
            .keep_focus(true)
            .on_input(Message::Typed),
    )
    .id(FIELD)
    .into()
}

struct Find(Option<Rectangle>);

impl Operation for Find {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&FIELD) {
            self.0 = Some(bounds);
        }
    }
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
}

struct Update {
    redraw: RedrawRequest,
    messages: Vec<Message>,
    shift: f32,
    caret: Option<Rectangle>,
}

impl Surface {
    fn new() -> Self {
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self { renderer, cache: user_interface::Cache::new() }
    }

    /// Builds at `now`, sends the events, and says where the field stands.
    fn run(
        &mut self,
        view: impl FnOnce() -> Element<'static, Message>,
        now: Instant,
        events: &[Event],
        cursor: mouse::Cursor,
    ) -> Update {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(now, || {
            UserInterface::build(view(), SIZE, cache, &mut self.renderer)
        });
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            events,
            cursor,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, input_method, .. } = state else {
            panic!("the widgets are outdated");
        };
        let mut find = Find(None);
        ui.operate(&self.renderer, &mut find);
        self.cache = ui.into_cache();
        let caret = match input_method {
            InputMethod::Enabled { cursor, .. } => Some(cursor),
            InputMethod::Disabled => None,
        };
        Update {
            redraw: redraw_request,
            messages,
            shift: find.0.expect("the field").x - LEFT,
            caret,
        }
    }

    fn rebuild(&mut self, since: Option<Instant>, now: Instant) -> Update {
        self.run(
            || placed(plate(), since, 1.0),
            now,
            &[],
            mouse::Cursor::Unavailable,
        )
    }

    fn frame(&mut self, since: Option<Instant>, now: Instant) -> Update {
        self.scaled_frame(since, now, 1.0)
    }

    fn scaled_frame(&mut self, since: Option<Instant>, now: Instant, scale: f32) -> Update {
        self.run(
            || placed(plate(), since, scale),
            now,
            &[redraw(now)],
            mouse::Cursor::Unavailable,
        )
    }

    fn pixels(&mut self, view: Element<'static, Message>, now: Instant) -> Vec<u8> {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(now, || {
            UserInterface::build(view, SIZE, cache, &mut self.renderer)
        });
        let _ = ui.update(
            &[redraw(now)],
            mouse::Cursor::Unavailable,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(
            &mut self.renderer,
            &iced::Theme::Dark,
            &renderer::Style { text_color: Color::WHITE },
            mouse::Cursor::Unavailable,
        );
        self.cache = ui.into_cache();
        self.renderer.screenshot(
            Size::new(SIZE.width as u32, SIZE.height as u32),
            1.0,
            WALL,
        )
    }
}

fn redraw(now: Instant) -> Event {
    Event::Window(window::Event::RedrawRequested(now))
}

fn key(text: &str) -> Event {
    let key = Key::Character(text.into());
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: Some(text.into()),
        repeat: false,
    })
}

/// The field's place in each ms of a shake that starts at rest.
fn shifts(scale: f32) -> Vec<f32> {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.scaled_frame(None, start, scale);
    (0..=450)
        .map(|ms| {
            surface
                .scaled_frame(Some(start), start + ms * MS, scale)
                .shift
        })
        .collect()
}

fn reach(shifts: &[f32]) -> (f32, f32) {
    shifts
        .iter()
        .fold((0.0, 0.0), |(low, high), shift| {
            (shift.min(low), shift.max(high))
        })
}

#[test]
fn three_swings_the_last_one_smaller_and_back_in_place() {
    let _motion = isolate(State::DEFAULT);
    for scale in [1.0, 1.25] {
        let shifts = shifts(scale);
        assert_eq!(reach(&shifts[..133]), (-8.0, 8.0), "{scale}: 1");
        assert_eq!(
            reach(&shifts[134..266]),
            (-8.0, 8.0),
            "{scale}: 2"
        );
        assert_eq!(reach(&shifts[267..]), (-4.0, 4.0), "{scale}: 3");
        assert!(shifts[10] < 0.0, "it starts to the left");
        assert_eq!(shifts[0], 0.0);
        assert_ne!(shifts[390], 0.0, "it takes the whole time");
        assert!(
            shifts[400..]
                .iter()
                .all(|shift| *shift == 0.0),
            "exactly its place after {SHAKE:?}"
        );
        let turns = shifts
            .iter()
            .filter(|shift| **shift != 0.0)
            .map(|shift| shift.signum())
            .collect::<Vec<_>>()
            .chunk_by(|a, b| a == b)
            .count();
        assert_eq!(turns, 6, "{scale}: left and right three times");
        for shift in &shifts {
            let pixels = shift * scale;
            assert!(
                (pixels - pixels.round()).abs() < 1e-3,
                "{shift} is {pixels} physical pixels at {scale}"
            );
        }
    }
}

#[test]
fn a_second_failure_goes_on_from_where_the_field_is() {
    let _motion = isolate(State::DEFAULT);
    let first = Instant::now();
    for gap in [20, 33, 60, 100, 233, 300, 390] {
        let mut surface = Surface::new();
        surface.frame(None, first);
        for ms in 0..gap {
            surface.frame(Some(first), first + ms * MS);
        }
        let second = first + gap * MS;
        let mut before = surface.frame(Some(first), second).shift;
        for ms in 0..=450 {
            let shift = surface
                .frame(Some(second), second + ms * MS)
                .shift;
            assert!(
                (shift - before).abs() <= 2.0,
                "a jump from {before} to {shift}, {ms} ms after a failure at {gap} ms"
            );
            assert!(shift.abs() <= 8.0);
            assert!(ms < 400 || shift == 0.0, "it ends at rest");
            if ms == 366 {
                assert_ne!(shift, 0.0, "the second shake is a whole one");
            }
            before = shift;
        }
    }
}

#[test]
fn a_rebuild_with_the_same_failure_starts_nothing() {
    let _motion = isolate(State::DEFAULT);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(None, start);
    let undisturbed = shifts(1.0);
    for ms in 0..=450 {
        let now = start + ms * MS;
        surface.rebuild(Some(start), now);
        let update = surface.frame(Some(start), now);
        assert_eq!(update.shift, undisturbed[ms as usize], "{ms} ms");
    }
    for seconds in 1..20 {
        let now = start + Duration::from_secs(seconds);
        let update = surface.frame(Some(start), now);
        assert_eq!(update.shift, 0.0);
        assert_eq!(update.redraw, RedrawRequest::Wait);
    }
}

#[test]
fn it_asks_for_frames_only_while_it_shakes_and_sends_no_message() {
    let _motion = isolate(State::DEFAULT);
    let mut surface = Surface::new();
    let start = Instant::now();
    assert_eq!(
        surface.frame(None, start).redraw,
        RedrawRequest::Wait
    );
    for ms in 0..400 {
        let update = surface.frame(Some(start), start + ms * MS);
        assert_eq!(update.redraw, RedrawRequest::NextFrame, "{ms} ms");
        assert!(update.messages.is_empty());
    }
    assert_eq!(
        surface
            .frame(Some(start), start + 400 * MS)
            .redraw,
        RedrawRequest::Wait
    );
}

#[test]
fn a_shake_that_starts_later_waits_at_rest() {
    let _motion = isolate(State::DEFAULT);
    let mut surface = Surface::new();
    let now = Instant::now();
    let start = now + 90 * MS;
    let update = surface.frame(Some(start), now);
    assert_eq!(update.shift, 0.0);
    assert_eq!(update.redraw, RedrawRequest::At(start));
    assert_eq!(
        surface
            .frame(Some(start), start - MS)
            .shift,
        0.0
    );
    assert_eq!(
        surface
            .frame(Some(start), start + 33 * MS)
            .shift,
        -8.0
    );
}

#[test]
fn a_surface_without_frames_shows_the_field_in_its_place() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let later = start + Duration::from_secs(5);

    let mut covered = Surface::new();
    covered.frame(None, start);
    covered.rebuild(Some(start), start);
    let first = covered.frame(Some(start), later);
    assert_eq!(
        (first.shift, first.redraw),
        (0.0, RedrawRequest::Wait)
    );

    let mut stopped = Surface::new();
    stopped.frame(None, start);
    assert_eq!(
        stopped
            .frame(Some(start), start + 33 * MS)
            .shift,
        -8.0
    );
    assert_eq!(stopped.frame(Some(start), later).shift, 0.0);

    let mut mounted = Surface::new();
    let first = mounted.frame(Some(start), later);
    assert_eq!(
        (first.shift, first.redraw),
        (0.0, RedrawRequest::Wait)
    );
}

#[test]
fn motion_off_keeps_the_field_in_its_place() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        let mut surface = Surface::new();
        let start = Instant::now();
        surface.frame(None, start);
        for ms in [0, 1, 33, 100, 399] {
            let update = surface.frame(Some(start), start + ms * MS);
            assert_eq!(
                (update.shift, update.redraw),
                (0.0, RedrawRequest::Wait)
            );
        }
        motion::set_scale(1.0);
        motion::set_on(true);
        let again = start + Duration::from_secs(1);
        surface.frame(Some(again), again);
        assert_eq!(
            surface
                .frame(Some(again), again + 33 * MS)
                .shift,
            -8.0
        );
        motion::set_scale(off.scale);
        motion::set_on(off.on);
        assert_eq!(
            surface
                .frame(Some(again), again + 34 * MS)
                .shift,
            0.0,
            "it lands in one frame"
        );
    }
}

#[test]
fn the_scale_stretches_the_time_and_not_the_way() {
    let _motion = isolate(State { scale: 2.0, on: true });
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(None, start);
    surface.frame(Some(start), start);
    assert_eq!(
        surface
            .frame(Some(start), start + 67 * MS)
            .shift,
        -8.0
    );
    assert_ne!(
        surface
            .frame(Some(start), start + 780 * MS)
            .shift,
        0.0
    );
    assert_eq!(
        surface
            .frame(Some(start), start + 800 * MS)
            .shift,
        0.0
    );
}

#[test]
fn a_click_lands_where_the_field_is_drawn() {
    let _motion = isolate(State::DEFAULT);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(None, start);
    surface.frame(Some(start), start);
    let left = start + 33 * MS;
    assert_eq!(surface.frame(Some(start), left).shift, -8.0);
    let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    let mut click = |x: f32| {
        surface
            .run(
                || placed(plate(), Some(start), 1.0),
                left,
                std::slice::from_ref(&press),
                mouse::Cursor::Available(Point::new(x, 30.0)),
            )
            .messages
    };
    assert_eq!(click(LEFT - 4.0), [Message::Pressed]);
    assert_eq!(click(SIZE.width - LEFT - 4.0), []);
}

#[test]
fn typing_goes_on_and_the_caret_moves_with_the_field() {
    let _motion = isolate(State::DEFAULT);
    let mut surface = Surface::new();
    let start = Instant::now();
    let mut show = |value: &'static str, since, now, events: &[Event]| {
        surface.run(
            || placed(typed(value), since, 1.0),
            now,
            events,
            mouse::Cursor::Unavailable,
        )
    };
    let rest = show("12", None, start, &[redraw(start)]);
    let rest = rest
        .caret
        .expect("an open input method");
    show("12", Some(start), start, &[redraw(start)]);
    let now = start + 33 * MS;
    let update = show("12", Some(start), now, &[redraw(now)]);
    assert_eq!(update.shift, -8.0);
    let caret = update
        .caret
        .expect("an open input method");
    assert_eq!(caret.x, rest.x - 8.0, "the input method follows");
    let update = show("12", Some(start), now, &[key("3")]);
    assert_eq!(
        update.messages,
        [Message::Typed(String::from("123"))]
    );
    let now = start + 50 * MS;
    let update = show("123", Some(start), now, &[redraw(now)]);
    assert!(
        update.shift < 0.0,
        "typing does not end the shake, {}",
        update.shift
    );
}

#[test]
fn a_field_at_rest_is_drawn_as_without_the_shake() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let bare = || {
        container(typed("12"))
            .padding(LEFT)
            .into()
    };
    let plain = Surface::new().pixels(bare(), start);
    let mut surface = Surface::new();
    assert!(surface.pixels(placed(typed("12"), None, 1.0), start) == plain);
    let swung = start + 33 * MS;
    let shaken = surface.pixels(placed(typed("12"), Some(start), 1.0), swung);
    assert!(shaken != plain, "the picture moves");
    let over = start + 400 * MS;
    assert!(surface.pixels(placed(typed("12"), Some(start), 1.0), over) == plain);
}

#[test]
fn a_failure_waits_for_the_fade_that_brings_the_field_back() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut failure = Failure::default();
    assert_eq!(failure.at(), None);
    clock::at(start, || failure.strike());
    assert_eq!(
        failure.at(),
        Some(start),
        "a field in sight shakes at once"
    );

    clock::at(start + 50 * MS, || failure.cover(true));
    let back = start + 1000 * MS;
    clock::at(back, || {
        failure.cover(false);
        failure.strike();
    });
    assert_eq!(failure.at(), Some(back + fade_through::OUT));

    clock::at(back + 2000 * MS, || failure.cover(true));
    let back = back + 3000 * MS;
    clock::at(back, || failure.cover(false));
    clock::at(back + 30 * MS, || failure.strike());
    assert_eq!(
        failure.at(),
        Some(back + fade_through::OUT),
        "the refusal comes a moment after the step ends"
    );
    clock::at(back + 500 * MS, || failure.strike());
    assert_eq!(failure.at(), Some(back + 500 * MS));

    failure.clear();
    assert_eq!(failure.at(), None);
}

#[test]
fn a_failure_waits_for_nothing_with_motion_off() {
    let _motion = isolate(State { scale: 1.0, on: false });
    let start = Instant::now();
    let mut failure = Failure::default();
    clock::at(start, || {
        failure.cover(true);
        failure.cover(false);
        failure.strike();
    });
    assert_eq!(failure.at(), Some(start));
}

#[test]
fn an_output_s_scale_comes_from_its_two_sizes() {
    assert_eq!(
        output_scale((2560, 1440), (2560, 1440)),
        Some(1.0)
    );
    assert_eq!(
        output_scale((2048, 1152), (2560, 1440)),
        Some(1.25)
    );
    assert_eq!(
        output_scale((1152, 2048), (2560, 1440)),
        Some(1.25),
        "rotated"
    );
    assert_eq!(
        output_scale((2560, 1440), (3840, 2160)),
        Some(1.5)
    );
    assert_eq!(output_scale((0, 0), (2560, 1440)), None);
    assert_eq!(output_scale((2560, 1440), (0, 0)), None);
}

#[test]
fn one_scale_serves_every_output() {
    assert_eq!(common_scale(&[]), 1.0);
    assert_eq!(common_scale(&[1.25]), 1.25);
    assert_eq!(common_scale(&[1.25, 1.25]), 1.25);
    assert_eq!(common_scale(&[1.0, 2.0]), 1.0);

    let _motion = isolate(State::DEFAULT);
    let cases: [(&[f32], f32); 7] = [
        (&[1.0, 1.25], 8.0),
        (&[1.5, 1.0], 8.0),
        (&[1.25, 1.5, 1.0], 8.0),
        (&[1.0, 1.125], 8.0),
        (&[4.0 / 3.0, 1.0], 6.0),
        (&[1.0, 1.6], 5.0),
        (&[4.0 / 3.0], 7.5),
    ];
    for (scales, furthest) in cases {
        let shifts = shifts(common_scale(scales));
        let (left, right) = reach(&shifts);
        assert!(
            (left + furthest).abs() < 1e-3 && (right - furthest).abs() < 1e-3,
            "{left} to {right} on {scales:?}"
        );
        for shift in shifts {
            for scale in scales {
                let pixels = shift * scale;
                assert!(
                    (pixels - pixels.round()).abs() < 1e-3,
                    "{shift} on {scale}"
                );
            }
        }
    }
    let apart = common_scale(&[1.0, 1.1]);
    assert_eq!(apart, 1.0, "no step up to 8 px is whole on both");
    assert_eq!(reach(&shifts(apart)), (-8.0, 8.0));
}
