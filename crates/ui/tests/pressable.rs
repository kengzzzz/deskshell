//! The pressable's tints and clicks, driven as iced_exwlshell drives a surface.

use std::time::{Duration, Instant};

use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{QUICK, SHORT, State, isolate};
use deskshell_ui::ease::ink;
use deskshell_ui::{fonts, icon, pill_button, pressable, primed};
use iced::advanced::renderer::{self, Headless};
use iced::advanced::{clipboard, mouse};
use iced::event::Status;
use iced::widget::{Space, button, column, container};
use iced::window::{self, RedrawRequest};
use iced::{Color, Element, Event, Length, Pixels, Point, Size, touch};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const SIZE: Size = Size::new(200.0, 80.0);
const FRAME: Duration = Duration::from_micros(4_167);
const BASE: Color = Color::from_rgb8(0x20, 0x20, 0x28);
const HOVER: Color = Color::from_rgb8(0x60, 0x60, 0x68);
const INSIDE: Point = Point::new(100.0, 20.0);
const OUTSIDE: Point = Point::new(100.0, 60.0);

#[derive(Debug, Clone, PartialEq)]
enum Message {
    Clicked,
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
}

#[derive(Debug, PartialEq)]
struct Outcome {
    redraw: RedrawRequest,
    interaction: mouse::Interaction,
    status: Status,
    messages: Vec<Message>,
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

    /// Builds the view again for each event, as a message to another surface does.
    fn send(&mut self, view: Element<'_, Message>, event: Event, at: Point) -> Outcome {
        self.run(view, event, mouse::Cursor::Available(at), false)
            .0
    }

    fn frame(&mut self, view: Element<'_, Message>, now: Instant, at: Point) -> (Outcome, [u8; 3]) {
        let event = Event::Window(window::Event::RedrawRequested(now));
        self.run(view, event, mouse::Cursor::Available(at), true)
    }

    fn run(
        &mut self,
        view: Element<'_, Message>,
        event: Event,
        cursor: mouse::Cursor,
        draw: bool,
    ) -> (Outcome, [u8; 3]) {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(view, SIZE, cache, &mut self.renderer);
        let mut messages = Vec::new();
        let (state, statuses) = ui.update(
            &[event],
            cursor,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, mouse_interaction, .. } = state else {
            panic!("the layout does not change");
        };
        let mut color = [0; 3];
        if draw {
            ui.draw(
                &mut self.renderer,
                &iced::Theme::TokyoNight,
                &renderer::Style { text_color: Color::WHITE },
                cursor,
            );
            let (width, height) = (SIZE.width as u32, SIZE.height as u32);
            let rgba = self
                .renderer
                .screenshot(Size::new(width, height), 1.0, Color::BLACK);
            let at = ((INSIDE.y as u32 * width + INSIDE.x as u32) * 4) as usize;
            color.copy_from_slice(&rgba[at..at + 3]);
        }
        self.cache = ui.into_cache();
        let outcome = Outcome {
            redraw: redraw_request,
            interaction: mouse_interaction,
            status: statuses[0],
            messages,
        };
        (outcome, color)
    }
}

fn view<'a>(enabled: bool) -> Element<'a, Message> {
    column![
        pressable(
            Space::new()
                .width(Length::Fill)
                .height(40)
        )
        .width(Length::Fill)
        .fill(BASE, HOVER)
        .on_press_maybe(enabled.then_some(Message::Clicked))
    ]
    .into()
}

fn moved(position: Point) -> Event {
    Event::Mouse(mouse::Event::CursorMoved { position })
}

fn pressed() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
}

fn released() -> Event {
    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
}

fn rgb(color: Color) -> [u8; 3] {
    let [r, g, b, _] = color.into_rgba8();
    [r, g, b]
}

/// Draws frames until the surface asks for no more. Returns the red of each and the count.
fn fade(surface: &mut Surface, at: Point) -> Vec<u8> {
    let mut now = Instant::now();
    let mut reds = Vec::new();
    loop {
        let (outcome, [red, ..]) = surface.frame(view(true), now, at);
        reds.push(red);
        if outcome.redraw == RedrawRequest::Wait {
            return reds;
        }
        assert_eq!(outcome.redraw, RedrawRequest::NextFrame);
        assert!(
            outcome.messages.is_empty(),
            "a frame sends no message"
        );
        assert!(reds.len() < 60, "the fade never rests");
        now += FRAME;
    }
}

#[test]
fn entering_shows_the_whole_tint_in_the_next_frame() {
    let mut surface = Surface::new();
    let (rest, color) = surface.frame(view(true), Instant::now(), OUTSIDE);
    assert_eq!(
        (rest.redraw, color),
        (RedrawRequest::Wait, rgb(BASE))
    );
    let entered = surface.send(view(true), moved(INSIDE), INSIDE);
    assert_eq!(entered.redraw, RedrawRequest::NextFrame);
    assert_eq!(entered.interaction, mouse::Interaction::Pointer);
    let (outcome, color) = surface.frame(view(true), Instant::now(), INSIDE);
    assert_eq!(
        (outcome.redraw, color),
        (RedrawRequest::Wait, rgb(HOVER)),
        "full at once, and no frame after it"
    );
    let still = surface.send(
        view(true),
        moved(INSIDE + iced::Vector::new(3.0, 0.0)),
        INSIDE,
    );
    assert_eq!(
        still.redraw,
        RedrawRequest::Wait,
        "a move inside asks for nothing"
    );
}

const LIT: Color = Color::from_rgb8(0xe0, 0xe0, 0xe8);

/// Frames at a few times after the change that brought `view`, with the red of each.
fn after<'a>(
    surface: &mut Surface,
    start: Instant,
    view: impl Fn() -> Element<'a, Message>,
    times: &[Duration],
) -> Vec<(u8, RedrawRequest)> {
    clock::at(start, || {
        times
            .iter()
            .map(|at| {
                let (outcome, [red, ..]) = surface.frame(view(), start + *at, OUTSIDE);
                (red, outcome.redraw)
            })
            .collect()
    })
}

#[test]
fn an_eased_fill_comes_in_over_short_and_a_plain_one_at_once() {
    let _motion = isolate(State::DEFAULT);
    let view = |lit: bool, ease: bool| -> Element<'_, Message> {
        let fill = if lit { LIT } else { BASE };
        let button = pressable(
            Space::new()
                .width(Length::Fill)
                .height(40),
        )
        .width(Length::Fill)
        .fill(fill, fill)
        .on_press(Message::Clicked);
        column![if ease { button.ease() } else { button }].into()
    };
    let [dark, lit] = [BASE, LIT].map(|color| rgb(color)[0]);
    let times = [Duration::ZERO, SHORT / 2, SHORT];
    for on in [true, false] {
        let mut surface = Surface::new();
        let start = Instant::now();
        surface.frame(view(!on, true), start, OUTSIDE);
        let steps = after(&mut surface, start, || view(on, true), &times);
        let [from, to] = if on { [dark, lit] } else { [lit, dark] };
        assert_eq!(steps[0], (from, RedrawRequest::NextFrame));
        assert!(
            steps[1].0.abs_diff(from.midpoint(to)) <= 2,
            "{steps:?}"
        );
        assert_eq!(steps[2], (to, RedrawRequest::Wait));

        surface.frame(view(!on, false), start, OUTSIDE);
        let steps = after(
            &mut surface,
            start,
            || view(on, false),
            &times[..1],
        );
        assert_eq!(steps, [(to, RedrawRequest::Wait)]);
    }
}

#[test]
fn an_ink_eases_the_icons_that_set_no_colour() {
    let _motion = isolate(State::DEFAULT);
    let mut system = iced::advanced::graphics::text::font_system()
        .write()
        .unwrap();
    for font in fonts::all() {
        system.load_font(std::borrow::Cow::Borrowed(font));
    }
    drop(system);
    // A filled square covers the pixel that is read.
    let view = |lit: bool| -> Element<'_, Message> {
        let color = if lit { LIT } else { BASE };
        container(ink(icon("stop").size(120.0).fill(true), color))
            .center_x(Length::Fill)
            .into()
    };
    let probe = |surface: &mut Surface, lit: bool, now: Instant| {
        let event = Event::Window(window::Event::RedrawRequested(now));
        surface.run(view(lit), event, mouse::Cursor::Unavailable, true)
    };
    let mut surface = Surface::new();
    let start = Instant::now();
    assert_eq!(probe(&mut surface, false, start).1, rgb(BASE));
    clock::at(start, || {
        let (outcome, color) = probe(&mut surface, true, start);
        assert_eq!(
            (outcome.redraw, color),
            (RedrawRequest::NextFrame, rgb(BASE))
        );
        let (_, [red, ..]) = probe(&mut surface, true, start + SHORT / 2);
        assert!(red.abs_diff(0x80) <= 2, "{red}");
        let (outcome, color) = probe(&mut surface, true, start + SHORT);
        assert_eq!(
            (outcome.redraw, color),
            (RedrawRequest::Wait, rgb(LIT))
        );
    });
}

#[test]
fn leaving_fades_the_tint_and_then_rests() {
    let mut surface = Surface::new();
    surface.frame(view(true), Instant::now(), INSIDE);
    let left = surface.send(view(true), moved(OUTSIDE), OUTSIDE);
    assert_eq!(left.redraw, RedrawRequest::NextFrame);
    let reds = fade(&mut surface, OUTSIDE);
    assert!(
        reds.is_sorted_by(|a, b| a >= b),
        "it only goes down: {reds:?}"
    );
    assert!(
        reds[0] > rgb(HOVER)[0] - 8,
        "from the full tint: {reds:?}"
    );
    assert_eq!(reds.last(), Some(&rgb(BASE)[0]));
    let expected = QUICK.as_micros() / FRAME.as_micros();
    let frames = reds.len() as u128;
    assert!(
        (expected - 1..=expected + 2).contains(&frames),
        "{frames} frames for {QUICK:?}"
    );
    let (after, color) = surface.frame(view(true), Instant::now() + QUICK, OUTSIDE);
    assert_eq!(
        (after.redraw, color),
        (RedrawRequest::Wait, rgb(BASE))
    );
}

#[test]
fn a_click_shows_the_press_fires_once_and_fades_back() {
    let mut surface = Surface::new();
    surface.frame(view(true), Instant::now(), INSIDE);
    let press = surface.send(view(true), pressed(), INSIDE);
    assert_eq!(press.redraw, RedrawRequest::NextFrame);
    assert_eq!(
        press.messages,
        [],
        "it fires on release, as iced's button"
    );
    let (held, [red, ..]) = surface.frame(view(true), Instant::now(), INSIDE);
    assert_eq!(held.redraw, RedrawRequest::Wait);
    assert!(red > rgb(HOVER)[0] + 5, "{red}");
    let release = surface.send(view(true), released(), INSIDE);
    assert_eq!(release.messages, [Message::Clicked]);
    assert_eq!(release.redraw, RedrawRequest::NextFrame);
    let reds = fade(&mut surface, INSIDE);
    assert!(reds.is_sorted_by(|a, b| a >= b), "{reds:?}");
    assert_eq!(
        reds.last(),
        Some(&rgb(HOVER)[0]),
        "back to the hover tint"
    );
    let again = surface.send(view(true), released(), INSIDE);
    assert_eq!(again.messages, []);
}

#[test]
fn a_release_outside_fires_nothing() {
    let mut surface = Surface::new();
    surface.frame(view(true), Instant::now(), INSIDE);
    surface.send(view(true), pressed(), INSIDE);
    surface.send(view(true), moved(OUTSIDE), OUTSIDE);
    let reds = fade(&mut surface, OUTSIDE);
    assert_eq!(
        reds.last(),
        Some(&rgb(BASE)[0]),
        "the press fades with the hover"
    );
    let release = surface.send(view(true), released(), OUTSIDE);
    assert_eq!(release.messages, []);
    let later = surface.send(view(true), released(), INSIDE);
    assert_eq!(later.messages, [], "and the press is over");
}

#[test]
fn a_disabled_pressable_shows_and_fires_nothing() {
    let mut surface = Surface::new();
    surface.frame(view(false), Instant::now(), OUTSIDE);
    for event in [moved(INSIDE), pressed(), released()] {
        let outcome = surface.send(view(false), event, INSIDE);
        assert_eq!(
            outcome,
            Outcome {
                redraw: RedrawRequest::Wait,
                interaction: mouse::Interaction::None,
                status: Status::Ignored,
                messages: Vec::new(),
            }
        );
        let (_, color) = surface.frame(view(false), Instant::now(), INSIDE);
        assert_eq!(color, rgb(BASE));
    }
}

#[test]
fn a_tint_drops_at_once_when_the_pressable_is_disabled() {
    let mut surface = Surface::new();
    surface.frame(view(true), Instant::now(), INSIDE);
    surface.send(view(true), pressed(), INSIDE);
    let (outcome, color) = surface.frame(view(false), Instant::now(), INSIDE);
    assert_eq!(
        (outcome.redraw, color),
        (RedrawRequest::Wait, rgb(BASE))
    );
    let release = surface.send(view(false), released(), INSIDE);
    assert_eq!(release.messages, []);
    let later = surface.send(view(true), released(), INSIDE);
    assert_eq!(
        later.messages,
        [],
        "a release it ignored still ends the press"
    );
}

#[test]
fn a_lost_release_leaves_no_press_behind() {
    let mut surface = Surface::new();
    surface.frame(view(true), Instant::now(), INSIDE);
    surface.send(view(true), pressed(), INSIDE);
    surface.run(
        view(true),
        Event::Mouse(mouse::Event::CursorLeft),
        mouse::Cursor::Unavailable,
        false,
    );
    fade(&mut surface, OUTSIDE);
    surface.send(view(true), moved(INSIDE), INSIDE);
    let (_, color) = surface.frame(view(true), Instant::now(), INSIDE);
    assert_eq!(color, rgb(HOVER), "hovered and not pressed");
}

#[test]
fn a_primed_root_fires_only_for_a_press_it_saw() {
    let mut surface = Surface::new();
    let early = surface.send(primed(view(true)), released(), INSIDE);
    assert_eq!(
        early.messages,
        [],
        "the press began before the surface was there"
    );
    assert_eq!(early.redraw, RedrawRequest::NextFrame);
    let press = surface.send(primed(view(true)), pressed(), INSIDE);
    assert_eq!(press.messages, []);
    let release = surface.send(primed(view(true)), released(), INSIDE);
    assert_eq!(release.messages, [Message::Clicked]);
}

#[test]
fn a_pill_shows_its_hover_on_every_base() {
    let theme = deskshell_ui::Theme::default();
    let colors = &theme.colors;
    let pill = |base: Option<Color>| -> Element<'_, Message> {
        let pill = pill_button(&theme, "", "")
            .width(200.0)
            .height(40.0)
            .on_press(Message::Clicked);
        container(match base {
            Some(base) => pill.base(base),
            None => pill,
        })
        .into()
    };
    let on_black = |color: Color| {
        [color.r, color.g, color.b].map(|channel| (channel * color.a * 255.0).round() as u8)
    };
    for (name, base, wanted) in [
        (
            "the default",
            None,
            Some(colors.container_highest),
        ),
        (
            "none",
            Some(Color::TRANSPARENT),
            Some(colors.container_highest),
        ),
        (
            "the highest container",
            Some(colors.container_highest),
            None,
        ),
        ("danger", Some(colors.danger_container), None),
    ] {
        let mut surface = Surface::new();
        let start = Instant::now();
        let (_, rest) = surface.frame(pill(base), start, OUTSIDE);
        assert_eq!(
            rest,
            on_black(base.unwrap_or(colors.container_high)),
            "{name}"
        );
        let entered = surface.send(pill(base), moved(INSIDE), INSIDE);
        assert_eq!(entered.redraw, RedrawRequest::NextFrame, "{name}");
        let (_, hovered) = surface.frame(pill(base), start, INSIDE);
        assert!(
            hovered
                .iter()
                .zip(rest)
                .all(|(hovered, rest)| *hovered >= rest + 7),
            "{name}: {rest:?} {hovered:?}"
        );
        if let Some(wanted) = wanted {
            assert_eq!(hovered, on_black(wanted), "{name}");
        }
        surface.send(pill(base), pressed(), INSIDE);
        let (_, held) = surface.frame(pill(base), start, INSIDE);
        assert!(
            held[0] > hovered[0],
            "{name}: {hovered:?} {held:?}"
        );
    }
}

/// The buttons of a toast fade with it while the pointer may rest on one.
#[test]
fn a_hovered_pill_fades_with_its_card() {
    let theme = deskshell_ui::Theme::default();
    for base in [theme.colors.container_high, theme.colors.container_highest, theme.colors.accent] {
        let seen = [1.0, 0.5, 0.1, 0.0].map(|alpha| {
            let pill = || -> Element<'_, Message> {
                container(
                    pill_button(&theme, "", "")
                        .width(200.0)
                        .height(40.0)
                        .base(base)
                        .opacity(alpha)
                        .on_press(Message::Clicked),
                )
                .into()
            };
            let mut surface = Surface::new();
            let (_, [rest, ..]) = surface.frame(pill(), Instant::now(), OUTSIDE);
            surface.send(pill(), moved(INSIDE), INSIDE);
            let (_, [hovered, ..]) = surface.frame(pill(), Instant::now(), INSIDE);
            hovered - rest
        });
        assert!(seen.is_sorted_by(|a, b| a >= b), "{seen:?}");
        assert!(seen[2] <= 2 && seen[3] == 0, "{seen:?}");
    }
}

#[test]
fn a_hover_no_one_sees_asks_for_no_frame() {
    let plate = || -> Element<'_, Message> {
        container(
            pressable(Space::new())
                .width(200)
                .height(40)
                .fill(BASE, BASE)
                .on_press(Message::Clicked),
        )
        .into()
    };
    let mut surface = Surface::new();
    surface.frame(plate(), Instant::now(), OUTSIDE);
    let entered = surface.send(plate(), moved(INSIDE), INSIDE);
    assert_eq!(entered.redraw, RedrawRequest::Wait);
    let press = surface.send(plate(), pressed(), INSIDE);
    assert_eq!(
        press.redraw,
        RedrawRequest::NextFrame,
        "but its press shows"
    );
}

/// What a click does must not differ from the iced button the pressable replaced.
#[test]
fn clicks_match_the_iced_button() {
    let iced = |enabled: bool| -> Element<'_, Message> {
        column![
            button(
                Space::new()
                    .width(Length::Fill)
                    .height(40)
            )
            .padding(0)
            .width(Length::Fill)
            .on_press_maybe(enabled.then_some(Message::Clicked))
        ]
        .into()
    };
    let finger = touch::Finger(0);
    let touch_down = |position| Event::Touch(touch::Event::FingerPressed { id: finger, position });
    let touch_up = |position| Event::Touch(touch::Event::FingerLifted { id: finger, position });
    let touch_lost = |position| Event::Touch(touch::Event::FingerLost { id: finger, position });
    let right = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right));
    let steps = [
        (moved(INSIDE), INSIDE, true),
        (pressed(), INSIDE, true),
        (released(), INSIDE, true),
        (pressed(), INSIDE, true),
        (moved(OUTSIDE), OUTSIDE, true),
        (moved(INSIDE), INSIDE, true),
        (released(), INSIDE, true),
        (pressed(), INSIDE, true),
        (moved(OUTSIDE), OUTSIDE, true),
        (released(), OUTSIDE, true),
        (pressed(), OUTSIDE, true),
        (moved(INSIDE), INSIDE, true),
        (released(), INSIDE, true),
        (right, INSIDE, true),
        (touch_down(INSIDE), INSIDE, true),
        (touch_up(INSIDE), INSIDE, true),
        (touch_down(INSIDE), INSIDE, true),
        (touch_lost(INSIDE), INSIDE, true),
        (touch_up(INSIDE), INSIDE, true),
        (pressed(), INSIDE, false),
        (released(), INSIDE, false),
        (pressed(), INSIDE, true),
        (moved(INSIDE), INSIDE, false),
        (released(), INSIDE, true),
    ];
    let mut old = Surface::new();
    let mut new = Surface::new();
    for (index, (event, at, enabled)) in steps.into_iter().enumerate() {
        let before = old.send(iced(enabled), event.clone(), at);
        let after = new.send(view(enabled), event.clone(), at);
        assert_eq!(
            (before.messages, before.status, before.interaction),
            (after.messages, after.status, after.interaction),
            "step {index}, {event:?}"
        );
    }
}
