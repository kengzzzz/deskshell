//! The swap of one step's content for the next, driven at made-up instants.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{self, State, isolate};
use deskshell_ui::fade_through::{FadeThrough, IN, OUT, ink, inked};
use deskshell_ui::{
    Theme, avatar, fade_through, fonts, icon, lock, pill_button, pin_field, pressable,
    touch_indicator,
};
use iced::advanced::renderer::{self, Headless};
use iced::advanced::{clipboard, mouse};
use iced::keyboard::{self, Key, key};
use iced::widget::image::Handle;
use iced::widget::{Space, container, mouse_area, stack, text};
use iced::window::{self, RedrawRequest};
use iced::{Background, Color, Element, Event, Length, Pixels, Point, Size, touch};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const SIZE: Size = Size::new(120.0, 80.0);
const WALL: Color = Color::BLACK;
const AT: Point = Point::new(60.0, 40.0);

/// Each step is a plate of its own channel, so one pixel shows how much of each is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Pin,
    Touch,
    Done,
}

impl Step {
    fn color(self) -> Color {
        match self {
            Self::Pin => Color::from_rgb8(255, 0, 0),
            Self::Touch => Color::from_rgb8(0, 255, 0),
            Self::Done => Color::from_rgb8(0, 0, 255),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Message {
    Pressed(Step),
    Released(Step),
    Typed(Step),
    Drawn(Step),
}

/// Says each frame and key it gets, as `Measure` does with a height and a field with a digit.
fn plate(step: Step) -> Element<'static, Message> {
    let plate = container(Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(ink(step.color()))),
            ..container::Style::default()
        });
    let area = mouse_area(plate)
        .on_press(Message::Pressed(step))
        .on_release(Message::Released(step))
        .interaction(mouse::Interaction::Pointer);
    stack![area, Element::new(Report(step))].into()
}

struct Report(Step);

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for Report {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut iced::advanced::widget::Tree,
        _renderer: &iced::Renderer,
        _limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        iced::advanced::layout::Node::new(Size::ZERO)
    }

    fn update(
        &mut self,
        _tree: &mut iced::advanced::widget::Tree,
        event: &Event,
        _layout: iced::advanced::Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, Message>,
        _viewport: &iced::Rectangle,
    ) {
        match event {
            Event::Window(window::Event::RedrawRequested(_)) => {
                shell.publish(Message::Drawn(self.0));
            }
            Event::Keyboard(_) => shell.publish(Message::Typed(self.0)),
            _ => {}
        }
    }

    fn draw(
        &self,
        _tree: &iced::advanced::widget::Tree,
        _renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        _layout: iced::advanced::Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &iced::Rectangle,
    ) {
    }
}

type Steps = FadeThrough<'static, Step, Message>;

fn steps(step: Step) -> Steps {
    fade_through(step, plate)
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    size: Size,
}

struct Update {
    redraw: RedrawRequest,
    messages: Vec<Message>,
    pointer: mouse::Interaction,
    pixels: Vec<u8>,
}

impl Update {
    /// How much of each step the middle pixel shows.
    fn shown(&self) -> [f32; 3] {
        let at = (AT.y as usize * SIZE.width as usize + AT.x as usize) * 4;
        [0, 1, 2].map(|channel| f32::from(self.pixels[at + channel]) / 255.0)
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
        view: impl Into<Element<'static, Message>>,
        now: Instant,
        events: &[Event],
        cursor: mouse::Cursor,
    ) -> Update {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(now, || {
            UserInterface::build(view, self.size, cache, &mut self.renderer)
        });
        let update = self.update(&mut ui, events, cursor);
        self.cache = ui.into_cache();
        update
    }

    /// Frames from one build at `start`, as a surface gets them while no message comes. A release
    /// comes in front of each.
    fn play(
        &mut self,
        view: impl Into<Element<'static, Message>>,
        start: Instant,
        frames: &[u32],
        mut check: impl FnMut(u32, Update),
    ) {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(start, || {
            UserInterface::build(view, self.size, cache, &mut self.renderer)
        });
        for &ms in frames {
            let events = [release(), redraw(start + ms * MS)];
            let update = self.update(&mut ui, &events, mouse::Cursor::Available(AT));
            check(ms, update);
        }
        self.cache = ui.into_cache();
    }

    fn update(
        &mut self,
        ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
        events: &[Event],
        cursor: mouse::Cursor,
    ) -> Update {
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            events,
            cursor,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, mouse_interaction, .. } = state else {
            panic!("the widgets are outdated");
        };
        ui.draw(
            &mut self.renderer,
            &iced::Theme::Dark,
            &renderer::Style { text_color: Color::WHITE },
            cursor,
        );
        let size = Size::new(SIZE.width as u32, SIZE.height as u32);
        let pixels = self
            .renderer
            .screenshot(size, 1.0, WALL);
        Update { redraw: redraw_request, messages, pointer: mouse_interaction, pixels }
    }

    fn frame(&mut self, view: impl Into<Element<'static, Message>>, now: Instant) -> Update {
        self.run(
            view,
            now,
            &[redraw(now)],
            mouse::Cursor::Unavailable,
        )
    }

    fn at_rest(step: Step, now: Instant) -> Self {
        let mut surface = Self::new();
        surface.frame(steps(step), now);
        surface
    }
}

fn redraw(now: Instant) -> Event {
    Event::Window(window::Event::RedrawRequested(now))
}

fn press() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
}

fn release() -> Event {
    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
}

fn finger() -> Event {
    Event::Touch(touch::Event::FingerPressed { id: touch::Finger(0), position: AT })
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter()
        .zip(b)
        .all(|(a, b)| (a - b).abs() < 0.02)
}

#[track_caller]
fn assert_shown(update: &Update, wanted: [f32; 3]) {
    let shown = update.shown();
    assert!(close(shown, wanted), "{shown:?} for {wanted:?}");
}

#[test]
fn the_old_step_fades_out_and_then_the_new_one_in() {
    let _motion = isolate(State::DEFAULT);
    assert_eq!((OUT, IN), (90 * MS, 140 * MS));
    let start = Instant::now();
    for (from, to) in [(Step::Pin, Step::Touch), (Step::Touch, Step::Pin)] {
        let of = |old: f32, new: f32| {
            if from == Step::Pin { [old, new, 0.0] } else { [new, old, 0.0] }
        };
        let mut surface = Surface::at_rest(from, start);
        let mut at = |ms: u32| surface.frame(steps(to), start + ms * MS);
        assert_shown(&at(0), of(1.0, 0.0));
        assert_shown(&at(45), of(0.5, 0.0));
        assert_shown(&at(81), of(0.1, 0.0));
        assert_shown(&at(90), of(0.0, 0.0));
        assert_shown(&at(160), of(0.0, 0.5));
        assert_shown(&at(216), of(0.0, 0.9));
        let last = at(230);
        assert_shown(&last, of(0.0, 1.0));
        assert_eq!(last.redraw, RedrawRequest::Wait);
    }
}

#[test]
fn it_asks_for_frames_only_while_it_fades() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::new();
    let first = surface.frame(steps(Step::Pin), start);
    assert_eq!(
        first.redraw,
        RedrawRequest::Wait,
        "nothing fades at the mount"
    );
    assert_shown(&first, [1.0, 0.0, 0.0]);
    for ms in 0..230 {
        let update = surface.frame(steps(Step::Touch), start + ms * MS);
        assert_eq!(update.redraw, RedrawRequest::NextFrame, "{ms} ms");
        assert_eq!(
            update.messages,
            [Message::Drawn(Step::Touch)],
            "the fade itself sends nothing, and the old step is not heard"
        );
    }
    let rest = surface.frame(steps(Step::Touch), start + 230 * MS);
    assert_eq!(rest.redraw, RedrawRequest::Wait);
}

#[test]
fn a_step_that_turns_back_goes_on_from_what_shows() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::at_rest(Step::Pin, start);
    surface.frame(steps(Step::Touch), start);
    let turn = start + 45 * MS;
    assert_shown(
        &surface.frame(steps(Step::Touch), turn),
        [0.5, 0.0, 0.0],
    );
    assert_shown(
        &surface.frame(steps(Step::Pin), turn),
        [0.5, 0.0, 0.0],
    );
    assert_shown(
        &surface.frame(steps(Step::Pin), turn + 35 * MS),
        [0.75, 0.0, 0.0],
    );
    let rest = surface.frame(steps(Step::Pin), turn + 70 * MS);
    assert_shown(&rest, [1.0, 0.0, 0.0]);
    assert_eq!(rest.redraw, RedrawRequest::Wait);

    let mut surface = Surface::at_rest(Step::Pin, start);
    surface.frame(steps(Step::Touch), start);
    let turn = start + 160 * MS;
    assert_shown(
        &surface.frame(steps(Step::Touch), turn),
        [0.0, 0.5, 0.0],
    );
    assert_shown(
        &surface.frame(steps(Step::Pin), turn),
        [0.0, 0.5, 0.0],
    );
    assert_shown(
        &surface.frame(steps(Step::Pin), turn + 45 * MS),
        [0.0, 0.0, 0.0],
    );
    assert_shown(
        &surface.frame(steps(Step::Pin), turn + 115 * MS),
        [0.5, 0.0, 0.0],
    );
    assert_shown(
        &surface.frame(steps(Step::Pin), turn + 185 * MS),
        [1.0, 0.0, 0.0],
    );
}

#[test]
fn a_third_step_waits_for_the_first_to_leave() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::at_rest(Step::Pin, start);
    surface.frame(steps(Step::Touch), start);
    let update = surface.frame(steps(Step::Done), start + 45 * MS);
    assert_shown(&update, [0.5, 0.0, 0.0]);
    assert_eq!(update.messages, [Message::Drawn(Step::Done)]);
    assert_shown(
        &surface.frame(steps(Step::Done), start + 160 * MS),
        [0.0, 0.0, 0.5],
    );
}

#[test]
fn the_new_step_takes_keys_from_the_first_frame_and_the_pointer_once_it_is_drawn() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let key = Key::Character("7".into());
    let typed = Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: Some("7".into()),
        repeat: false,
    });
    let mut surface = Surface::at_rest(Step::Pin, start);
    for ms in [0, 1, 45, 89, 90, 160, 229, 230] {
        let mut send = |event: &Event| {
            surface.run(
                steps(Step::Touch),
                start + ms * MS,
                std::slice::from_ref(event),
                mouse::Cursor::Available(AT),
            )
        };
        assert_eq!(
            send(&typed).messages,
            [Message::Typed(Step::Touch)],
            "{ms} ms"
        );
        let drawn = ms >= 90;
        let pressed: &[Message] = if drawn { &[Message::Pressed(Step::Touch)] } else { &[] };
        let press = send(&press());
        assert_eq!(press.messages, pressed, "{ms} ms");
        assert_eq!(
            press.pointer == mouse::Interaction::Pointer,
            drawn,
            "{ms} ms: {:?}",
            press.pointer
        );
        assert_eq!(send(&finger()).messages, pressed, "{ms} ms");
    }
}

#[test]
fn a_step_can_wait_for_its_first_press() {
    let start = Instant::now();
    let wait = 400 * MS;
    let states = [State::DEFAULT, State { scale: 0.0, on: true }, State { scale: 1.0, on: false }];
    for state in states {
        let _motion = isolate(state);
        for press in [press(), finger()] {
            let mut surface = Surface::at_rest(Step::Pin, start);
            let cache = std::mem::take(&mut surface.cache);
            // No frame and no rebuild comes in between, and the wait still ends.
            let mut ui = clock::at(start, || {
                let view = steps(Step::Touch).presses_from(Some(start + wait));
                UserInterface::build(view, surface.size, cache, &mut surface.renderer)
            });
            let mut send = |ms: u32, event: &Event| {
                let now = start + ms * MS;
                clock::at(now, || {
                    surface.update(
                        &mut ui,
                        &[redraw(now), event.clone()],
                        mouse::Cursor::Available(AT),
                    )
                })
            };
            let dropped = send(399, &press);
            assert_eq!(dropped.messages, [Message::Drawn(Step::Touch)]);
            assert_eq!(dropped.pointer, mouse::Interaction::Pointer);
            assert_shown(&dropped, [0.0, 1.0, 0.0]);
            assert_eq!(
                send(400, &press).messages,
                [Message::Drawn(Step::Touch), Message::Pressed(Step::Touch)]
            );
        }
    }
}

#[test]
fn the_fade_goes_on_with_no_rebuild_between_its_frames() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::at_rest(Step::Pin, start);
    let frames = [0, 45, 81, 90, 160, 216, 230];
    let mut seen = 0;
    surface.play(
        steps(Step::Touch),
        start,
        &frames,
        |ms, update| {
            let (wanted, messages): (_, &[Message]) = match ms {
                0 => ([1.0, 0.0, 0.0], &[Message::Drawn(Step::Touch)]),
                45 => ([0.5, 0.0, 0.0], &[Message::Drawn(Step::Touch)]),
                81 => ([0.1, 0.0, 0.0], &[Message::Drawn(Step::Touch)]),
                // The release came while the last frame still showed the old step.
                90 => ([0.0, 0.0, 0.0], &[Message::Drawn(Step::Touch)]),
                _ => (
                    [0.0, [0.5, 0.9, 1.0][seen - 4], 0.0],
                    &[Message::Released(Step::Touch), Message::Drawn(Step::Touch)],
                ),
            };
            assert_shown(&update, wanted);
            assert_eq!(update.messages, messages, "{ms} ms");
            let redraw = if ms < 230 { RedrawRequest::NextFrame } else { RedrawRequest::Wait };
            assert_eq!(update.redraw, redraw, "{ms} ms");
            seen += 1;
        },
    );
    assert_eq!(seen, frames.len());
}

#[test]
fn a_press_that_is_dropped_ends_the_fade() {
    let start = Instant::now();
    for (scale, ms) in [(1.0, 0), (1.0, 45), (1.0, 89), (100.0, 45), (100.0, 8_000)] {
        let _motion = isolate(State { scale, on: true });
        for press in [press(), finger()] {
            let mut surface = Surface::at_rest(Step::Pin, start);
            let cache = std::mem::take(&mut surface.cache);
            // A dropped press sends no message, so nothing builds the view again.
            let mut ui = clock::at(start, || {
                UserInterface::build(
                    steps(Step::Touch),
                    surface.size,
                    cache,
                    &mut surface.renderer,
                )
            });
            let mut send =
                |events: &[Event]| surface.update(&mut ui, events, mouse::Cursor::Available(AT));
            let now = start + ms * MS;
            let old = send(&[redraw(now)]);
            assert!(old.shown()[0] > 0.0, "{ms} ms at {scale}");
            assert!(old.shown()[1] == 0.0, "{ms} ms at {scale}");

            // The second one comes before the new step is drawn.
            for _ in 0..2 {
                let dropped = send(&[press.clone(), release()]);
                assert_eq!(dropped.messages, [], "{ms} ms at {scale}");
                assert_eq!(dropped.redraw, RedrawRequest::NextFrame);
            }

            let now = now + 4 * MS;
            let whole = send(&[redraw(now)]);
            assert_shown(&whole, [0.0, 1.0, 0.0]);
            assert_eq!(whole.redraw, RedrawRequest::Wait);
            assert_eq!(whole.messages, [Message::Drawn(Step::Touch)]);
            let acts = send(std::slice::from_ref(&press));
            assert_eq!(acts.messages, [Message::Pressed(Step::Touch)]);
            surface.cache = ui.into_cache();

            // The next step fades as ever.
            surface.frame(steps(Step::Pin), now);
            let half = now + motion::length(OUT) / 2;
            assert_shown(
                &surface.frame(steps(Step::Pin), half),
                [0.0, 0.5, 0.0],
            );
        }
    }
}

/// Counts the frames it gets.
struct Counted(Rc<Cell<u32>>);

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for Counted {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut iced::advanced::widget::Tree,
        _renderer: &iced::Renderer,
        _limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        iced::advanced::layout::Node::new(Size::ZERO)
    }

    fn update(
        &mut self,
        _tree: &mut iced::advanced::widget::Tree,
        event: &Event,
        _layout: iced::advanced::Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn iced::advanced::Clipboard,
        _shell: &mut iced::advanced::Shell<'_, Message>,
        _viewport: &iced::Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(_)) = event {
            self.0.set(self.0.get() + 1);
        }
    }

    fn draw(
        &self,
        _tree: &iced::advanced::widget::Tree,
        _renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        _layout: iced::advanced::Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &iced::Rectangle,
    ) {
    }
}

#[test]
fn the_old_step_is_dropped_at_the_turn_with_no_rebuild() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let frames = Rc::new(Cell::new(0));
    let counted = |step| {
        let frames = Rc::clone(&frames);
        fade_through(step, move |step| match step {
            Step::Pin => Element::new(Counted(Rc::clone(&frames))),
            _ => plate(step),
        })
    };
    let mut surface = Surface::new();
    surface.frame(counted(Step::Pin), start);
    frames.set(0);
    let mut last = 0;
    surface.play(
        counted(Step::Touch),
        start,
        &[0, 45, 89, 90, 160, 230, 500],
        |ms, _| {
            last += u32::from(ms < 90);
            assert_eq!(frames.get(), last, "{ms} ms");
            // One is the test's and one the builder's.
            let held = Rc::strong_count(&frames) - 2;
            assert_eq!(held, usize::from(ms < 90), "{ms} ms");
        },
    );
    assert_eq!(last, 3);
}

#[test]
fn content_that_must_be_seen_ends_the_fade_at_once() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    for ms in [0, 30, 120, 200] {
        let mut surface = Surface::at_rest(Step::Touch, start);
        surface.frame(steps(Step::Pin), start);
        surface.frame(steps(Step::Pin), start + ms * MS);
        let update = surface.frame(steps(Step::Pin).still(true), start + ms * MS);
        assert_shown(&update, [1.0, 0.0, 0.0]);
        assert_eq!(update.redraw, RedrawRequest::Wait);
        let after = surface.frame(steps(Step::Pin), start + (ms + 1) * MS);
        assert_shown(&after, [1.0, 0.0, 0.0]);
    }
}

#[test]
fn another_subject_shows_at_once() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::at_rest(Step::Touch, start);
    let update = surface.frame(steps(Step::Pin).subject(1), start);
    assert_shown(&update, [1.0, 0.0, 0.0]);
    assert_eq!(update.redraw, RedrawRequest::Wait);

    surface.frame(steps(Step::Touch).subject(1), start + 10 * MS);
    let half = surface.frame(steps(Step::Touch).subject(1), start + 55 * MS);
    assert_shown(&half, [0.5, 0.0, 0.0]);
    let update = surface.frame(steps(Step::Touch).subject(2), start + 56 * MS);
    assert_shown(&update, [0.0, 1.0, 0.0]);
    assert_eq!(update.redraw, RedrawRequest::Wait);
}

#[test]
fn a_surface_without_frames_shows_the_new_step() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let later = start + Duration::from_secs(5);

    let mut covered = Surface::at_rest(Step::Pin, start);
    covered.run(
        steps(Step::Touch),
        start,
        &[],
        mouse::Cursor::Unavailable,
    );
    let first = covered.frame(steps(Step::Touch), later);
    assert_shown(&first, [0.0, 1.0, 0.0]);
    assert_eq!(first.redraw, RedrawRequest::Wait);

    let mut stopped = Surface::at_rest(Step::Pin, start);
    stopped.frame(steps(Step::Touch), start);
    stopped.frame(steps(Step::Touch), start + 30 * MS);
    let first = stopped.frame(steps(Step::Touch), later);
    assert_shown(&first, [0.0, 1.0, 0.0]);
    assert_eq!(first.redraw, RedrawRequest::Wait);
}

#[test]
fn motion_off_swaps_in_one_frame() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        let start = Instant::now();
        let mut surface = Surface::at_rest(Step::Pin, start);
        let update = surface.frame(steps(Step::Touch), start);
        assert_shown(&update, [0.0, 1.0, 0.0]);
        assert_eq!(update.redraw, RedrawRequest::Wait);

        motion::set_scale(1.0);
        motion::set_on(true);
        surface.frame(steps(Step::Pin), start);
        surface.frame(steps(Step::Pin), start + 45 * MS);
        motion::set_scale(off.scale);
        motion::set_on(off.on);
        let update = surface.frame(steps(Step::Pin), start + 46 * MS);
        assert_shown(&update, [1.0, 0.0, 0.0]);
        assert_eq!(update.redraw, RedrawRequest::Wait);
    }
}

#[test]
fn the_old_step_is_built_only_while_it_leaves() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let built = Rc::new(Cell::new((0, 0)));
    let counted = |step| {
        let built = Rc::clone(&built);
        fade_through(step, move |step| {
            let (pin, touch) = built.get();
            built.set(match step {
                Step::Pin => (pin + 1, touch),
                _ => (pin, touch + 1),
            });
            plate(step)
        })
    };
    let mut surface = Surface::new();
    surface.frame(counted(Step::Pin), start);
    assert_eq!(built.take(), (1, 0));
    surface.frame(counted(Step::Touch), start);
    surface.frame(counted(Step::Touch), start + 45 * MS);
    assert_eq!(built.take(), (2, 2));
    surface.frame(counted(Step::Touch), start + 100 * MS);
    surface.frame(counted(Step::Touch), start + 500 * MS);
    assert_eq!(built.take(), (0, 2));
}

#[test]
fn the_old_step_keeps_its_place_when_the_surface_resizes() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let low = |step| {
        let theme = Theme::default();
        fade_through(step, move |_| {
            container(
                text("PIN")
                    .size(20)
                    .style(inked(theme.colors.text_primary)),
            )
            .center(Length::Fill)
            .into()
        })
    };
    let mut surface = Surface::new();
    surface.frame(low(Step::Pin), start);
    let before = surface
        .frame(low(Step::Touch), start)
        .pixels;
    surface.size.height = 60.0;
    let after = surface
        .frame(low(Step::Touch), start)
        .pixels;
    assert!(
        before == after,
        "the old text moved with the new height"
    );
    let settled = surface
        .frame(low(Step::Touch), start + 300 * MS)
        .pixels;
    assert!(
        settled != before,
        "the new one takes the new height"
    );
}

type Piece = fn(&'static Theme) -> Element<'static, Message>;

/// One at a time, so none stands outside the picture.
const PIECES: [(&str, Piece); 15] = [
    ("icon", |theme| {
        icon("key")
            .color(theme.colors.text_primary)
            .into()
    }),
    ("text", |theme| {
        text("Plain")
            .style(inked(theme.colors.text_primary))
            .into()
    }),
    ("a text with the surface's colour", |_| {
        text("Inherits").into()
    }),
    ("a pill", |theme| {
        pill_button(theme, "usb", "Pill")
            .on_press(Message::Pressed(Step::Pin))
            .into()
    }),
    ("a pill that is off", |theme| {
        pill_button(theme, "", "Pill").into()
    }),
    ("a Thai pill", |theme| {
        pill_button(theme, "", "ผสม")
            .on_press(Message::Pressed(Step::Pin))
            .into()
    }),
    ("a pressable", |theme| {
        pressable(text("Press").size(20))
            .ink(theme.colors.text_primary, theme.colors.tint)
            .outline(2.0, theme.colors.tint)
            .into()
    }),
    ("a filled pressable", |theme| {
        pressable(text("Press").size(20))
            .ink(theme.colors.text_primary, theme.colors.tint)
            .fill(
                theme.colors.container,
                theme.colors.container_high,
            )
            .into()
    }),
    ("the touch rings", |theme| {
        touch_indicator(theme)
            .core_size(30.0)
            .into()
    }),
    ("the lock's touch rings", |theme| {
        lock::touch_ring(theme).into()
    }),
    ("an avatar", |theme| {
        avatar(theme, None)
            .size(60.0)
            .ring(true)
            .initial(Some('a'))
            .into()
    }),
    ("a picture", |theme| {
        avatar(theme, Some(&PICTURE))
            .size(60.0)
            .ring(true)
            .into()
    }),
    ("an empty field", |theme| {
        pin_field(theme, look(theme), 0)
            .width(SIZE.width)
            .into()
    }),
    ("a field", |theme| {
        pin_field(theme, look(theme), 3)
            .on_submit(Some(Message::Pressed(Step::Pin)))
            .caret(true)
            .width(SIZE.width)
            .into()
    }),
    ("a status line", |theme| {
        lock::status_line(
            theme,
            "warning",
            theme.colors.danger,
            "Wrong",
            theme.colors.danger,
        )
        .into()
    }),
];

static PICTURE: LazyLock<Handle> =
    LazyLock::new(|| Handle::from_rgba(8, 8, [200, 120, 40, 255].repeat(64)));

fn look(theme: &Theme) -> lock::FieldLook<'static> {
    lock::FieldLook {
        icon: "error",
        icon_color: theme.colors.danger,
        border: theme.colors.danger,
        placeholder: "PIN",
        placeholder_color: theme.colors.text_primary,
    }
}

#[test]
fn the_shared_pieces_fade_and_rest_as_they_are() {
    let _motion = isolate(State::DEFAULT);
    let theme: &'static Theme = Box::leak(Box::new(Theme::default()));
    let start = Instant::now();
    let empty = Surface::new()
        .frame(Element::new(Report(Step::Pin)), start)
        .pixels;
    let strength = |pixels: &[u8]| -> u64 {
        pixels
            .iter()
            .zip(&empty)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum()
    };
    for (name, piece) in PIECES {
        // Pictures and rings start with their first frames.
        let shown = start + 50 * MS;
        let mut bare = Surface::new();
        bare.frame(piece(theme), start);
        let bare = bare.frame(piece(theme), shown).pixels;
        assert!(strength(&bare) > 500, "{name} shows nothing");
        let swap = |step| fade_through(step, move |_| piece(theme));
        let mut surface = Surface::new();
        surface.frame(swap(Step::Pin), start);
        assert!(
            surface
                .frame(swap(Step::Pin), shown)
                .pixels
                == bare,
            "{name} at rest"
        );
        surface.frame(swap(Step::Touch), shown);
        let half = surface
            .frame(swap(Step::Touch), shown + 45 * MS)
            .pixels;
        let share = strength(&half) as f64 / strength(&bare) as f64;
        assert!((0.35..0.65).contains(&share), "{name}: {share}");
        let gone = surface
            .frame(
                swap(Step::Touch),
                shown + 90 * MS - Duration::from_micros(1),
            )
            .pixels;
        assert!(
            gone.iter()
                .zip(&empty)
                .all(|(a, b)| a.abs_diff(*b) <= 1),
            "{name} does not fade"
        );
    }
}
