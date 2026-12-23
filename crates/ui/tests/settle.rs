//! The wrapper that eases a card into its place, driven as iced_exwlshell drives a surface.

use std::cell::Cell;
use std::time::{Duration, Instant};

use deskshell_ui::anim::motion::{self, State, isolate};
use deskshell_ui::anim::{Easing, progress};
use deskshell_ui::{Settle, fonts, scroll, settle};
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{clipboard, mouse};
use iced::widget::{Space, container, mouse_area, responsive, tooltip};
use iced::window::{self, RedrawRequest};
use iced::{
    Background, Color, Element, Event, Length, Pixels, Point, Rectangle, Size, Vector, padding,
};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const SIZE: Size = Size::new(80.0, 120.0);
const TOP: f32 = 20.0;
const CARD: f32 = 40.0;
const NAME: Id = Id::new("card");

const WALL: Color = Color::from_rgb8(25, 25, 25);
const GLASS: Color = Color::from_rgb8(50, 50, 200);
const TIP: Color = Color::from_rgb8(200, 50, 50);

#[derive(Debug, Clone, PartialEq)]
enum Message {
    Pressed,
    Missed,
    Scrolled(f32, Size),
}

type Setup = fn(Settle<'static, Message>) -> Settle<'static, Message>;

fn plain(settle: Settle<'static, Message>) -> Settle<'static, Message> {
    settle
}

fn fill(color: Color) -> impl Fn(&iced::Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        ..container::Style::default()
    }
}

fn plate() -> Element<'static, Message> {
    let plate = container(Space::new())
        .id(NAME)
        .width(Length::Fill)
        .height(CARD)
        .style(fill(GLASS));
    mouse_area(plate)
        .on_press(Message::Pressed)
        .into()
}

fn below(card: impl Into<Element<'static, Message>>) -> Element<'static, Message> {
    let place = container(card)
        .padding(padding::top(TOP))
        .width(Length::Fill)
        .height(Length::Fill);
    mouse_area(place)
        .on_press(Message::Missed)
        .into()
}

fn card(from: f32, setup: Setup) -> Element<'static, Message> {
    below(setup(settle(plate(), Vector::new(0.0, from))))
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    size: Size,
}

struct Update {
    redraw: RedrawRequest,
    messages: Vec<Message>,
    shift: Vector,
}

struct Find(Option<Rectangle>);

impl Operation for Find {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&NAME) {
            self.0 = Some(bounds);
        }
    }
}

impl Surface {
    fn new() -> Self {
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self { renderer, cache: user_interface::Cache::new(), size: SIZE }
    }

    fn run(
        &mut self,
        view: Element<'_, Message>,
        event: Event,
        cursor: mouse::Cursor,
        draw: bool,
    ) -> (Update, Vec<u8>) {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(view, self.size, cache, &mut self.renderer);
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            &[event],
            cursor,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, .. } = state else {
            panic!("the widgets are outdated");
        };
        let mut find = Find(None);
        ui.operate(&self.renderer, &mut find);
        let mut pixels = Vec::new();
        if draw {
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                cursor,
            );
            let size = Size::new(self.size.width as u32, self.size.height as u32);
            pixels = self
                .renderer
                .screenshot(size, 1.0, WALL);
        }
        self.cache = ui.into_cache();
        let shift = find.0.expect("the card").position() - Point::new(0.0, TOP);
        (
            Update { redraw: redraw_request, messages, shift },
            pixels,
        )
    }

    fn frame(&mut self, view: Element<'_, Message>, now: Instant) -> Update {
        self.run(
            view,
            redraw(now),
            mouse::Cursor::Unavailable,
            false,
        )
        .0
    }

    fn send(&mut self, view: Element<'_, Message>, event: Event, at: Point) -> Update {
        self.run(view, event, mouse::Cursor::Available(at), false)
            .0
    }

    /// The first redraw comes before the map and starts no clock.
    fn mapped(&mut self, view: impl Fn() -> Element<'static, Message>, now: Instant) {
        let first = self.frame(view(), now - 300 * MS);
        assert_eq!(first.redraw, RedrawRequest::NextFrame);
        let second = self.frame(view(), now);
        assert_ne!(second.redraw, RedrawRequest::Wait);
        assert_eq!(first.shift, second.shift, "no time passed unseen");
    }
}

fn redraw(now: Instant) -> Event {
    Event::Window(window::Event::RedrawRequested(now))
}

fn press() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
}

/// The steps as the surface draws them, each on the instant the widget asked for.
fn steps(from: f32, setup: Setup) -> Vec<(Duration, f32)> {
    let mut surface = Surface::new();
    let view = || card(from, setup);
    let start = Instant::now();
    surface.frame(view(), start - MS);
    let mut now = start;
    let mut steps = Vec::new();
    loop {
        let update = surface.frame(view(), now);
        steps.push((now - start, update.shift.y));
        assert!(steps.len() < 100, "it never rests: {steps:?}");
        // A timer fires a moment late.
        now = match update.redraw {
            RedrawRequest::At(at) => at + Duration::from_micros(50),
            RedrawRequest::NextFrame => panic!("a step is asked for by its time"),
            RedrawRequest::Wait => return steps,
        };
    }
}

fn shifts(steps: &[(Duration, f32)]) -> Vec<f32> {
    steps
        .iter()
        .map(|(_, shift)| *shift)
        .collect()
}

#[test]
fn it_draws_each_pixel_once_and_lands() {
    let drop = steps(-6.0, plain);
    assert_eq!(
        shifts(&drop),
        [-6.0, -5.0, -4.0, -3.0, -2.0, -1.0, 0.0]
    );
    let (last, _) = drop[6];
    assert!(
        (95 * MS..110 * MS).contains(&last),
        "the last pixel goes at {last:?}"
    );
    assert_eq!(
        shifts(&steps(8.0, plain)),
        [8.0, 7.0, 6.0, 5.0, 4.0, 3.0, 2.0, 1.0, 0.0]
    );
}

#[test]
fn it_follows_the_curve_at_any_frame_rate() {
    let mut surface = Surface::new();
    let view = || card(-6.0, plain);
    let start = Instant::now();
    surface.mapped(view, start);
    for frame in 0..50 {
        let now = start + frame * FRAME;
        let left = 1.0 - Easing::OutCubic.apply(progress(now, start, motion::ENTER));
        let update = surface.frame(view(), now);
        assert_eq!(
            update.shift,
            Vector::new(0.0, (-6.0 * left).round()),
            "frame {frame}"
        );
    }
}

#[test]
fn every_step_is_whole_in_physical_pixels() {
    fn at_125(settle: Settle<'static, Message>) -> Settle<'static, Message> {
        settle.scale_factor(1.25)
    }
    fn at_150(settle: Settle<'static, Message>) -> Settle<'static, Message> {
        settle.scale_factor(1.5)
    }
    for (from, setup, scale, count) in [
        (-4.0, at_125 as Setup, 1.25, 5),
        (8.0, at_125, 1.25, 10),
        (-6.0, at_150, 1.5, 9),
        (-6.0, at_125, 1.25, 8),
    ] {
        let steps = steps(from, setup);
        let pixels: Vec<f32> = shifts(&steps)
            .iter()
            .map(|shift| (shift * scale).abs())
            .collect();
        let wanted: Vec<f32> = (0..=count)
            .rev()
            .map(|pixel| pixel as f32)
            .collect();
        assert_eq!(pixels.len(), wanted.len(), "{pixels:?}");
        for (pixel, wanted) in pixels.iter().zip(&wanted) {
            assert!((pixel - wanted).abs() < 1e-4, "{pixels:?}");
        }
        assert_eq!(pixels.last(), Some(&0.0), "exactly at its place");
    }
}

#[test]
fn both_axes_move() {
    let mut surface = Surface::new();
    let view = || below(settle(plate(), Vector::new(4.0, -8.0)));
    let start = Instant::now();
    surface.mapped(view, start);
    let mut now = start;
    let mut seen = Vec::new();
    loop {
        let update = surface.frame(view(), now);
        if seen.last() != Some(&update.shift) {
            seen.push(update.shift);
        }
        let RedrawRequest::At(at) = update.redraw else {
            break;
        };
        now = at + Duration::from_micros(50);
    }
    assert_eq!(seen.first(), Some(&Vector::new(4.0, -8.0)));
    assert_eq!(seen.last(), Some(&Vector::ZERO));
    assert_eq!(
        seen.len(),
        1 + 4 + 8,
        "each axis steps in its own time: {seen:?}"
    );
}

#[test]
fn the_clock_starts_at_the_second_redraw() {
    let mut surface = Surface::new();
    let view = || card(-6.0, plain);
    let start = Instant::now();
    assert_eq!(surface.frame(view(), start).shift.y, -6.0);
    let late = start + 2_000 * MS;
    let second = surface.frame(view(), late);
    assert_eq!(second.shift.y, -6.0, "a slow map costs no motion");
    assert_ne!(
        surface
            .frame(view(), late + 60 * MS)
            .shift
            .y,
        0.0
    );
    assert_eq!(
        surface
            .frame(view(), late + 120 * MS)
            .shift
            .y,
        0.0
    );
}

#[test]
fn a_new_size_keeps_the_clock() {
    let mut surface = Surface::new();
    let view = || card(-6.0, plain);
    let start = Instant::now();
    surface.mapped(view, start);
    assert_eq!(
        surface
            .frame(view(), start + 30 * MS)
            .shift
            .y,
        -3.0
    );
    surface.size.height += 60.0;
    assert_eq!(
        surface
            .frame(view(), start + 46 * MS)
            .shift
            .y,
        -2.0
    );
}

#[test]
fn at_rest_it_asks_for_nothing() {
    let mut surface = Surface::new();
    let view = || card(-6.0, plain);
    let start = Instant::now();
    surface.mapped(view, start);
    for ms in [102, 103, 180, 5_000] {
        let update = surface.frame(view(), start + ms * MS);
        assert_eq!(
            (update.shift, update.redraw),
            (Vector::ZERO, RedrawRequest::Wait),
            "{ms} ms"
        );
        assert_eq!(update.messages, []);
    }
}

#[test]
fn a_still_card_never_moves() {
    fn still(settle: Settle<'static, Message>) -> Settle<'static, Message> {
        settle.still(true)
    }
    let mut surface = Surface::new();
    let start = Instant::now();
    for (view, now) in [(still as Setup, start), (still, start + MS), (plain, start + 2 * MS)] {
        let update = surface.frame(card(-6.0, view), now);
        assert_eq!(
            (update.shift, update.redraw),
            (Vector::ZERO, RedrawRequest::Wait)
        );
    }

    let mut surface = Surface::new();
    surface.mapped(|| card(-6.0, plain), start);
    let update = surface.frame(card(-6.0, still), start + 10 * MS);
    assert_eq!(
        (update.shift, update.redraw),
        (Vector::ZERO, RedrawRequest::Wait),
        "one that moves lands at once"
    );
}

#[test]
fn motion_off_opens_at_the_place() {
    for state in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _guard = isolate(state);
        let mut surface = Surface::new();
        let update = surface.frame(card(-6.0, plain), Instant::now());
        assert_eq!(
            (update.shift, update.redraw),
            (Vector::ZERO, RedrawRequest::Wait),
            "the first frame, {state:?}"
        );
    }

    let _guard = isolate(State::DEFAULT);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.mapped(|| card(-6.0, plain), start);
    motion::set_on(false);
    let update = surface.frame(card(-6.0, plain), start + 10 * MS);
    assert_eq!(
        (update.shift, update.redraw),
        (Vector::ZERO, RedrawRequest::Wait),
        "switched off on the way"
    );
}

#[test]
fn it_follows_the_motion_scale() {
    let at = |scale| {
        let _guard = isolate(State { scale, on: true });
        steps(-6.0, plain)[6].0.as_secs_f32()
    };
    let ratio = at(2.0) / at(1.0);
    assert!((ratio - 2.0).abs() < 0.02, "{ratio}");
}

#[test]
fn a_delay_holds_the_start() {
    fn delayed(settle: Settle<'static, Message>) -> Settle<'static, Message> {
        settle.delay(20 * MS)
    }
    let (plain, delayed) = (steps(-6.0, plain), steps(-6.0, delayed));
    assert_eq!(shifts(&plain), shifts(&delayed));
    assert_eq!(delayed[0], (Duration::ZERO, -6.0));
    for (plain, delayed) in plain.iter().zip(&delayed).skip(1) {
        let wait = delayed.0 - plain.0;
        assert!(
            wait.abs_diff(20 * MS) < MS,
            "one timer covers the wait: {wait:?}"
        );
    }
}

#[test]
fn presses_follow_the_card() {
    let mut surface = Surface::new();
    let view = || card(-6.0, plain);
    let start = Instant::now();
    surface.mapped(view, start);
    let above = Point::new(10.0, TOP - 3.0);
    let bottom = Point::new(10.0, TOP + CARD - 3.0);
    let mut send = |at| {
        surface
            .send(view(), press(), at)
            .messages
    };
    assert!(send(above).contains(&Message::Pressed));
    assert_eq!(
        send(bottom),
        [Message::Missed],
        "the card is not there yet"
    );
    surface.frame(view(), start + 150 * MS);
    let mut send = |at| {
        surface
            .send(view(), press(), at)
            .messages
    };
    assert_eq!(send(above), [Message::Missed]);
    assert!(send(bottom).contains(&Message::Pressed));
}

#[test]
fn a_scroll_area_in_a_moving_card_reports_only_what_changed() {
    let view = |rows: f32| {
        let list = scroll(
            Space::new()
                .width(Length::Fill)
                .height(rows),
        )
        .on_scroll(|viewport| {
            Message::Scrolled(
                viewport.absolute_offset().y,
                viewport.content_bounds().size(),
            )
        });
        let card = container(list).id(NAME).height(CARD);
        below(settle(card, Vector::new(0.0, -6.0)))
    };
    let _motion = isolate(State::DEFAULT);
    let at = |offset, rows| [Message::Scrolled(offset, Size::new(SIZE.width, rows))];
    let mut surface = Surface::new();
    let start = Instant::now();
    let first = surface.frame(view(300.0), start - MS);
    assert_eq!(first.messages, at(0.0, 300.0));
    let mut steps = 0;
    let mut now = start;
    loop {
        let update = surface.frame(view(300.0), now);
        assert_eq!(update.messages, [], "at {}", update.shift.y);
        let RedrawRequest::At(at) = update.redraw else {
            break;
        };
        steps += 1;
        now = at + Duration::from_micros(50);
    }
    assert!(steps >= 6, "{steps}");

    let longer = surface.frame(view(400.0), now);
    assert_eq!(longer.messages, at(0.0, 400.0));
    motion::set_on(false);
    let wheel = Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
    });
    surface.send(view(400.0), wheel, Point::new(20.0, TOP + 5.0));
    let scrolled = surface.frame(view(400.0), now + MS);
    assert_eq!(scrolled.messages, at(72.0, 400.0));
}

fn rows(pixels: &[u8], color: Color) -> Vec<usize> {
    let rgba = color.into_rgba8();
    let (pixels, _) = pixels.as_chunks::<4>();
    pixels
        .chunks(SIZE.width as usize)
        .enumerate()
        .filter(|(_, row)| row.contains(&rgba))
        .map(|(y, _)| y)
        .collect()
}

#[test]
fn the_card_and_its_overlay_are_drawn_together() {
    let view = || {
        let tip = container(Space::new().width(20).height(10)).style(fill(TIP));
        let card = tooltip(plate(), tip, tooltip::Position::Bottom)
            .gap(2.0)
            .padding(0.0);
        below(settle(card, Vector::new(0.0, -6.0)))
    };
    let mut surface = Surface::new();
    let start = Instant::now();
    let cursor = mouse::Cursor::Available(Point::new(40.0, TOP + 10.0));
    let mut draw = |now| {
        let (update, pixels) = surface.run(view(), redraw(now), cursor, true);
        (
            update.shift.y,
            rows(&pixels, GLASS),
            rows(&pixels, TIP),
        )
    };
    draw(start - MS);
    draw(start);
    for ms in [0, 6, 17, 30, 46, 67, 102, 103] {
        let (shift, card, tip) = draw(start + ms * MS);
        let top = (TOP + shift) as usize;
        assert_eq!(
            card,
            (top..top + CARD as usize).collect::<Vec<_>>(),
            "{ms} ms"
        );
        assert_eq!(
            tip.first(),
            Some(&(top + CARD as usize + 2)),
            "the tooltip at {ms} ms"
        );
    }
}

#[test]
fn a_step_keeps_the_layout_of_the_card() {
    let layouts = Cell::new(0);
    let view = || {
        let card = responsive(|_| {
            layouts.set(layouts.get() + 1);
            plate()
        })
        .height(CARD);
        let place = container(settle(card, Vector::new(0.0, -6.0)))
            .padding(padding::top(TOP))
            .width(Length::Fill)
            .height(Length::Fill);
        Element::from(place)
    };
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(view(), start - MS);
    surface.frame(view(), start);
    let before = layouts.replace(0);
    surface.frame(view(), start + 60 * MS);
    let rebuilt = layouts.replace(0);
    surface.frame(view(), start + 60 * MS);
    assert!(before > 0);
    assert_eq!(
        rebuilt,
        layouts.get(),
        "the step laid nothing out again"
    );
}
