//! The presence row and column, driven as iced_exwlshell drives a surface.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deskshell_ui::anim::{clock, motion};
use deskshell_ui::{
    Leaving, Presence, fonts, presence, presence_column, presence_row, pressable, uncover_x,
    uncover_y,
};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, clipboard, mouse};
use iced::widget::{Space, column, container, row};
use iced::window::{self, RedrawRequest};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Length, Padding, Pixels, Point,
    Rectangle, Size, keyboard, touch,
};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const SURFACE: Size = Size::new(400.0, 200.0);

#[derive(Debug, Clone, PartialEq)]
enum Message {
    Activated(&'static str),
    Extent(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    name: &'static str,
    /// The name the widget tree was created for.
    born: &'static str,
    bounds: Rectangle,
}

#[derive(Debug, Default)]
struct Log {
    layouts: usize,
    drawn: Vec<Drawn>,
    input: Vec<&'static str>,
    frames: Vec<&'static str>,
    hovered: Vec<&'static str>,
}

/// Fills the length it is given, like a pill's plate, and activates on a release like a button.
struct Probe<'a> {
    name: &'static str,
    natural: Size,
    log: &'a RefCell<Log>,
}

struct ProbeState {
    born: &'static str,
    pressed: bool,
}

impl<'a> Probe<'a> {
    fn new(name: &'static str, width: f32, height: f32, log: &'a RefCell<Log>) -> Self {
        Self { name, natural: Size::new(width, height), log }
    }
}

impl Widget<Message, iced::Theme, iced::Renderer> for Probe<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ProbeState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ProbeState { born: self.name, pressed: false })
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.log.borrow_mut().layouts += 1;
        layout::Node::new(limits.resolve(Length::Shrink, Length::Shrink, self.natural))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let mut log = self.log.borrow_mut();
        match event {
            Event::Window(_) => log.frames.push(self.name),
            _ => log.input.push(self.name),
        }
        let state = tree.state.downcast_mut::<ProbeState>();
        let over = cursor.is_over(layout.bounds());
        if over {
            log.hovered.push(self.name);
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_)) if over => state.pressed = true,
            Event::Mouse(mouse::Event::ButtonReleased(_)) => {
                let held = std::mem::take(&mut state.pressed);
                if held && over {
                    shell.publish(Message::Activated(self.name));
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        _renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let born = tree
            .state
            .downcast_ref::<ProbeState>()
            .born;
        self.log
            .borrow_mut()
            .drawn
            .push(Drawn { name: self.name, born, bounds: layout.bounds() });
    }
}

impl<'a> From<Probe<'a>> for Element<'a, Message> {
    fn from(probe: Probe<'a>) -> Self {
        Element::new(probe)
    }
}

/// Lays its child out at its natural size, whatever the limits say.
struct Stubborn<'a> {
    child: Element<'a, Message>,
}

impl Widget<Message, iced::Theme, iced::Renderer> for Stubborn<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        self.child.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, SURFACE),
        )
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.child.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.child
            .as_widget()
            .mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.child.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }
}

#[derive(Debug)]
struct Step {
    redraw: RedrawRequest,
    pointer: mouse::Interaction,
    messages: Vec<Message>,
    drawn: Vec<Drawn>,
    layouts: usize,
}

impl Step {
    fn bounds(&self, name: &str) -> Option<Rectangle> {
        self.drawn
            .iter()
            .find(|drawn| drawn.name == name)
            .map(|drawn| drawn.bounds)
    }

    fn width(&self, name: &str) -> f32 {
        self.bounds(name)
            .map_or(0.0, |bounds| bounds.width)
    }

    fn x(&self, name: &str) -> f32 {
        self.bounds(name).expect("drawn").x
    }
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    log: RefCell<Log>,
    now: Instant,
}

fn frame(now: Instant) -> Event {
    Event::Window(window::Event::RedrawRequested(now))
}

fn pressed() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
}

fn released() -> Event {
    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
}

const AWAY: mouse::Cursor = mouse::Cursor::Unavailable;

fn at(x: f32, y: f32) -> mouse::Cursor {
    mouse::Cursor::Available(Point::new(x, y))
}

impl Surface {
    fn new() -> Self {
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self {
            renderer,
            cache: user_interface::Cache::new(),
            log: RefCell::new(Log::default()),
            now: Instant::now(),
        }
    }

    /// Builds the view once and runs the events on it one by one, with a draw after each. The
    /// view changes at the instant of its first frame.
    fn run<F>(&mut self, view: F, events: &[(Event, mouse::Cursor)]) -> Vec<Step>
    where
        F: for<'a> FnOnce(&'a RefCell<Log>) -> Element<'a, Message>,
    {
        self.log.replace(Log::default());
        if let Some((Event::Window(window::Event::RedrawRequested(now)), _)) = events.first() {
            self.now = *now;
        }
        let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
        let mut ui = clock::at(self.now, || {
            UserInterface::build(
                view(&self.log),
                SURFACE,
                cache,
                &mut self.renderer,
            )
        });
        let mut steps = Vec::new();
        for (event, cursor) in events {
            let mut messages = Vec::new();
            let (state, _) = ui.update(
                std::slice::from_ref(event),
                *cursor,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            let user_interface::State::Updated { redraw_request, mouse_interaction, .. } = state
            else {
                panic!("outdated");
            };
            ui.draw(
                &mut self.renderer,
                &iced::Theme::TokyoNight,
                &renderer::Style { text_color: Color::WHITE },
                *cursor,
            );
            let mut log = self.log.borrow_mut();
            steps.push(Step {
                redraw: redraw_request,
                pointer: mouse_interaction,
                messages,
                drawn: std::mem::take(&mut log.drawn),
                layouts: std::mem::take(&mut log.layouts),
            });
        }
        self.cache = ui.into_cache();
        steps
    }

    fn step<F>(&mut self, view: F, event: Event, cursor: mouse::Cursor) -> Step
    where
        F: for<'a> FnOnce(&'a RefCell<Log>) -> Element<'a, Message>,
    {
        self.run(view, &[(event, cursor)])
            .pop()
            .expect("one step")
    }

    fn redraw<F>(&mut self, view: F, now: Instant) -> Step
    where
        F: for<'a> FnOnce(&'a RefCell<Log>) -> Element<'a, Message>,
    {
        self.step(view, frame(now), AWAY)
    }

    /// Draws at 240 Hz from `start` until nothing asks for a frame.
    fn rest<F>(&mut self, view: F, start: Instant) -> (Vec<Step>, Instant)
    where
        F: for<'a> Fn(&'a RefCell<Log>) -> Element<'a, Message>,
    {
        let mut steps = Vec::new();
        let mut now = start;
        loop {
            let step = self.redraw(&view, now);
            let done = step.redraw == RedrawRequest::Wait;
            steps.push(step);
            if done {
                return (steps, now);
            }
            assert!(steps.len() < 200, "never rests");
            now += FRAME;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Item(&'static str, bool, f32);

const A: Item = Item("a", false, 40.0);
const B: Item = Item("b", false, 60.0);
const C: Item = Item("c", false, 30.0);

fn leaving(item: Item) -> Item {
    Item(item.0, true, item.2)
}

fn items<'a>(items: &[Item], log: &'a RefCell<Log>) -> Presence<'a, &'static str, Message> {
    presence_row().spacing(10).extend(
        items
            .iter()
            .map(|&Item(name, leaving, width)| {
                (
                    name,
                    leaving,
                    Probe::new(name, width, 20.0, log).into(),
                )
            }),
    )
}

/// The row with a marker behind it, whose place is the row's length.
fn marked<'a>(list: &[Item], log: &'a RefCell<Log>) -> Element<'a, Message> {
    row![items(list, log), Probe::new("end", 5.0, 20.0, log)].into()
}

fn out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

#[test]
fn children_of_the_first_layout_start_at_their_target() {
    let mut surface = Surface::new();
    let start = Instant::now();
    let first = surface.redraw(|log| marked(&[A, B], log), start);
    assert_eq!(first.redraw, RedrawRequest::Wait);
    assert_eq!(
        [first.width("a"), first.x("b"), first.width("b"), first.x("end")],
        [40.0, 50.0, 60.0, 110.0]
    );
    assert_eq!(
        first.layouts, 3,
        "one layout for each child at rest"
    );
}

#[test]
fn what_was_never_on_screen_does_not_grow() {
    let mut surface = Surface::new();
    surface.run(|log| marked(&[A], log), &[]);
    let first = surface.redraw(|log| marked(&[A, B], log), Instant::now());
    assert_eq!(first.redraw, RedrawRequest::Wait);
    assert_eq!(first.width("b"), 60.0);
}

#[test]
fn a_new_key_grows_from_nothing_to_its_natural_length() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A, C], log), start);
    let added = start + 1000 * MS;
    let times = [0, 45, 90, 135, 179, 180].map(|ms| (frame(added + ms * MS), AWAY));
    let steps = surface.run(|log| marked(&[A, B, C], log), &times);
    assert_eq!(steps[0].width("b"), 0.0);
    assert_eq!(
        steps[0].x("c"),
        50.0,
        "no jump on the first frame"
    );
    for (step, t) in steps[1..5]
        .iter()
        .zip([0.25, 0.5, 0.75, 179.0 / 180.0])
    {
        assert_eq!(step.redraw, RedrawRequest::NextFrame);
        assert!(
            (step.width("b") - 60.0 * out_cubic(t)).abs() <= 1.0,
            "{t}"
        );
        assert_eq!(
            step.width("b").fract(),
            0.0,
            "whole pixels while it moves"
        );
        let gap = step.x("c") - step.x("b") - step.width("b");
        assert_eq!(gap, 10.0, "the gap behind it was there before");
        let own = step.x("b") - 40.0;
        assert!((own - 10.0 * out_cubic(t)).abs() <= 1.0, "{t}");
    }
    assert_eq!(
        steps[5].redraw,
        RedrawRequest::NextFrame,
        "one frame follows the last step"
    );
    assert_eq!(
        [steps[5].x("b"), steps[5].width("b"), steps[5].x("c")],
        [50.0, 60.0, 120.0]
    );
    let later = surface.redraw(|log| marked(&[A, B, C], log), added + 200 * MS);
    assert_eq!(later.redraw, RedrawRequest::Wait);
}

#[test]
fn a_fractional_length_is_reached_exactly() {
    let odd = Item("odd", false, 33.4);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A], log), start);
    let (steps, _) = surface.rest(|log| marked(&[odd, A], log), start + 1000 * MS);
    assert_eq!(steps[0].x("a"), 0.0);
    let last = steps.last().expect("a last frame");
    assert_eq!([last.width("odd"), last.x("a")], [33.4, 43.4]);
    for step in &steps[2..steps.len() - 1] {
        let short = last.x("a") - step.x("a");
        assert!(
            (short - short.round()).abs() < 1e-4,
            "the neighbour is whole pixels away from its rest, not {short}"
        );
    }
}

#[test]
fn a_leaving_child_shrinks_to_nothing_and_its_drop_moves_nothing() {
    for (list, gone) in [
        ([leaving(A), B, C], vec![B, C]),
        ([A, leaving(B), C], vec![A, C]),
        ([A, B, leaving(C)], vec![A, B]),
        ([leaving(A), leaving(B), C], vec![C]),
        ([leaving(A), leaving(B), leaving(C)], vec![]),
    ] {
        let mut surface = Surface::new();
        let start = Instant::now();
        let full = surface.redraw(|log| marked(&[A, B, C], log), start);
        let removed = start + 1000 * MS;
        let (steps, end) = surface.rest(|log| marked(&list, log), removed);
        assert_eq!(steps[0].x("end"), full.x("end"));
        // The steepest frame of the curve hides a tenth. A gap that snaps would add 10 px.
        let last = steps.last().expect("a last frame");
        let most = (full.x("end") - last.x("end")) * 0.105 + 4.0;
        assert!(steps.windows(2).all(|pair| {
            let step = pair[0].x("end") - pair[1].x("end");
            (0.0..=most).contains(&step)
        }));
        let took = end - removed;
        assert!(took >= motion::EXIT + FRAME && took < motion::EXIT + 2 * FRAME);
        let dropped = surface.redraw(|log| marked(&gone, log), end + FRAME);
        assert_eq!(last.x("end"), dropped.x("end"), "{list:?}");
        assert_eq!(dropped.redraw, RedrawRequest::Wait);
    }
}

#[test]
fn a_leaving_child_eases_in() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[B], log), start);
    let removed = start + 1000 * MS;
    let times = [0, 30, 60, 90, 120, 124].map(|ms| (frame(removed + ms * MS), AWAY));
    let steps = surface.run(|log| marked(&[leaving(B)], log), &times);
    for (step, t) in steps
        .iter()
        .zip([0.0_f32, 0.25, 0.5, 0.75, 1.0])
    {
        assert!(
            (step.width("b") - 60.0 * (1.0 - t.powi(3))).abs() <= 1.0,
            "{t}"
        );
    }
    assert_eq!(steps[4].width("b"), 0.0);
    assert_eq!(steps[5].redraw, RedrawRequest::Wait);
}

#[test]
fn a_child_added_again_grows_back_from_where_it_is() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A, B], log), start);
    let removed = start + 1000 * MS;
    let steps = surface.run(
        |log| marked(&[A, leaving(B)], log),
        &[(frame(removed), AWAY), (frame(removed + 80 * MS), AWAY)],
    );
    let width = steps[1].width("b");
    assert!(width > 30.0 && width < 50.0, "{width}");
    let back = surface.redraw(|log| marked(&[A, B], log), removed + 84 * MS);
    assert_eq!(back.width("b"), width);
    let (steps, _) = surface.rest(|log| marked(&[A, B], log), removed + 88 * MS);
    assert!(
        steps
            .windows(2)
            .all(|pair| pair[1].width("b") >= pair[0].width("b"))
    );
    assert_eq!(
        steps
            .last()
            .expect("a last frame")
            .width("b"),
        60.0
    );
}

#[test]
fn still_jumps_without_a_frame() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A, B], log), start);
    surface.redraw(
        |log| marked(&[leaving(A), B, C], log),
        start + 1000 * MS,
    );
    let moving = surface.redraw(
        |log| marked(&[leaving(A), B, C], log),
        start + 1050 * MS,
    );
    assert_eq!(moving.redraw, RedrawRequest::NextFrame);
    let jumped = surface.step(
        |log| {
            row![items(&[leaving(A), B, C], log).still(true), Probe::new("end", 5.0, 20.0, log)]
                .into()
        },
        released(),
        AWAY,
    );
    assert_eq!(jumped.redraw, RedrawRequest::Wait);
    assert_eq!(
        [jumped.width("a"), jumped.x("b"), jumped.width("c"), jumped.x("end")],
        [0.0, 0.0, 30.0, 100.0]
    );
    let after = surface.redraw(|log| marked(&[B, C], log), start + 1100 * MS);
    assert_eq!(
        after.redraw,
        RedrawRequest::Wait,
        "nothing plays when it ends"
    );
    assert_eq!(after.x("end"), 100.0);
}

#[test]
fn a_change_without_a_frame_is_done_when_one_comes() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| reporting(&[A, C], log), start);
    let list = [A, B, leaving(C)];
    let moved = Event::Mouse(mouse::Event::CursorLeft);
    let waits = surface.step(|log| reporting(&list, log), moved, AWAY);
    assert_eq!(waits.width("b"), 0.0);
    let (steps, end) = surface.rest(|log| reporting(&list, log), start + 1000 * MS);
    assert_eq!(steps[0].width("b"), 60.0);
    assert_eq!(steps[0].width("c"), 0.0);
    assert_eq!(steps[0].x("end"), steps.last().unwrap().x("end"));
    assert!(end <= start + 1000 * MS + 2 * FRAME);
}

fn extents(steps: &[Step]) -> Vec<(usize, f32)> {
    steps
        .iter()
        .enumerate()
        .flat_map(|(at, step)| {
            step.messages
                .iter()
                .map(move |message| match message {
                    Message::Extent(extent) => (at, *extent),
                    Message::Activated(name) => panic!("{name} was activated"),
                })
        })
        .collect()
}

fn reporting<'a>(list: &[Item], log: &'a RefCell<Log>) -> Element<'a, Message> {
    row![items(list, log).on_extent(Message::Extent), Probe::new("end", 5.0, 20.0, log)].into()
}

#[test]
fn the_length_at_rest_is_published_once_per_change() {
    let mut surface = Surface::new();
    let start = Instant::now();
    let (steps, _) = surface.rest(|log| reporting(&[A], log), start);
    assert_eq!(extents(&steps), [(0, 40.0)]);
    let same = surface.redraw(|log| reporting(&[A], log), start + 100 * MS);
    assert!(same.messages.is_empty());

    let (steps, end) = surface.rest(|log| reporting(&[A, B], log), start + 1000 * MS);
    assert!(steps.len() > 40);
    assert_eq!(
        extents(&steps),
        [(0, 110.0)],
        "at once when it grows"
    );

    let (steps, end) = surface.rest(
        |log| reporting(&[leaving(A), B], log),
        end + 1000 * MS,
    );
    assert!(steps.len() > 25);
    assert_eq!(
        extents(&steps),
        [(steps.len() - 2, 60.0)],
        "with the last step when it shrinks"
    );
    let dropped = surface.redraw(|log| reporting(&[B], log), end + FRAME);
    assert!(dropped.messages.is_empty());

    let (steps, end) = surface.rest(
        |log| reporting(&[leaving(B)], log),
        end + 1000 * MS,
    );
    assert_eq!(extents(&steps), [(steps.len() - 2, 0.0)]);
    let empty = surface.redraw(|log| reporting(&[], log), end + FRAME);
    assert!(empty.messages.is_empty());
}

#[test]
fn an_exit_that_is_cancelled_publishes_nothing() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| reporting(&[A, B], log), start);
    let removed = start + 1000 * MS;
    for ms in [0, 40, 80] {
        let step = surface.redraw(
            |log| reporting(&[A, leaving(B)], log),
            removed + ms * MS,
        );
        assert!(step.messages.is_empty());
    }
    let (steps, _) = surface.rest(|log| reporting(&[A, B], log), removed + 90 * MS);
    assert!(steps.len() > 1);
    assert_eq!(extents(&steps), []);
}

#[test]
fn a_swap_publishes_its_growth_at_once_and_its_loss_at_rest() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| reporting(&[C], log), start);
    let (steps, end) = surface.rest(
        |log| reporting(&[leaving(C), B], log),
        start + 1000 * MS,
    );
    assert_eq!(extents(&steps), [(0, 60.0)]);
    surface.redraw(|log| reporting(&[B], log), end + FRAME);
    let (steps, _) = surface.rest(
        |log| reporting(&[leaving(B), C], log),
        end + 1000 * MS,
    );
    assert_eq!(extents(&steps), [(steps.len() - 2, 30.0)]);
}

#[test]
fn a_presence_inside_a_child_is_followed_and_reported_once() {
    fn nested<'a>(count: bool, log: &'a RefCell<Log>) -> Element<'a, Message> {
        let mut bell =
            presence_row()
                .spacing(4)
                .push("icon", false, Probe::new("icon", 16.0, 20.0, log));
        if count {
            bell = bell.push(
                "count",
                false,
                Probe::new("count", 12.0, 20.0, log),
            );
        }
        presence_row()
            .on_extent(Message::Extent)
            .push("bell", false, bell)
            .push(
                "clock",
                false,
                Probe::new("clock", 50.0, 20.0, log),
            )
            .into()
    }
    let mut surface = Surface::new();
    let start = Instant::now();
    let (steps, _) = surface.rest(|log| nested(false, log), start);
    assert_eq!(extents(&steps), [(0, 66.0)]);
    let (steps, _) = surface.rest(|log| nested(true, log), start + 1000 * MS);
    assert_eq!(steps[0].x("clock"), 16.0);
    let half = &steps[steps.len() / 2];
    assert!(half.x("clock") > 16.0 && half.x("clock") < 32.0);
    assert_eq!(extents(&steps), [(steps.len() - 1, 82.0)]);
    let idle = surface.redraw(|log| nested(true, log), start + 3000 * MS);
    assert_eq!(idle.redraw, RedrawRequest::Wait);
}

#[test]
fn a_moving_child_is_laid_out_once_a_frame() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A], log), start);
    let added = start + 1000 * MS;
    let times = [0, 50, 100, 150, 200, 250].map(|ms| (frame(added + ms * MS), AWAY));
    let steps = surface.run(|log| marked(&[A, B], log), &times);
    let layouts: Vec<_> = steps
        .iter()
        .map(|step| step.layouts)
        .collect();
    // The rebuild measures and lays out `b`. The first frame moves nothing yet.
    assert_eq!(layouts, [4, 3, 3, 3, 3, 0]);
}

#[test]
fn a_frame_that_moves_no_pixel_lays_nothing_out() {
    let place = |step: &Step| [step.width("b"), step.x("c"), step.x("end")];
    let changed = Duration::from_secs(1);
    for (before, after, length) in [
        ([A, leaving(B), C], [A, B, C], motion::ENTER),
        ([A, B, C], [A, leaving(B), C], motion::EXIT),
    ] {
        let mut surface = Surface::new();
        let start = Instant::now();
        surface.redraw(|log| marked(&before, log), start);
        let frames = length.div_duration_f32(FRAME).ceil() as u32;
        let times: Vec<_> = (0..=frames + 1)
            .map(|at| (frame(start + changed + at * FRAME), AWAY))
            .collect();
        let steps = surface.run(|log| marked(&after, log), &times);
        let (last, run) = steps
            .split_last()
            .expect("a last frame");
        assert_eq!(last.redraw, RedrawRequest::Wait);
        assert!(
            run.iter()
                .all(|step| step.redraw == RedrawRequest::NextFrame),
            "it asks for frames until it rests"
        );
        let idle: Vec<_> = steps
            .windows(2)
            .filter(|pair| place(&pair[0]) == place(&pair[1]))
            .map(|pair| pair[1].layouts)
            .collect();
        assert!(idle.len() > 5, "{idle:?}");
        // The end of a growth gets the layout of a child at rest.
        let landing = usize::from(length == motion::ENTER);
        let laid_out = idle
            .iter()
            .filter(|&&layouts| layouts > 0)
            .count();
        assert_eq!(laid_out, landing, "{idle:?}");
    }
}

#[test]
fn padding_and_a_gap_that_move_are_laid_out() {
    fn view<'a>(
        list: &[Item],
        [spacing, padding]: [f32; 2],
        log: &'a RefCell<Log>,
    ) -> Element<'a, Message> {
        let list = items(list, log)
            .spacing(spacing)
            .padding([0.0, padding]);
        row![list, Probe::new("end", 5.0, 20.0, log)].into()
    }
    let thin = Item("thin", false, 1.0);
    let start = Instant::now();
    for (before, after, space, [from, to]) in [
        (vec![], vec![thin], [0.0, 30.0], [0.0, 61.0]),
        (vec![A], vec![A, thin], [60.0, 0.0], [40.0, 101.0]),
    ] {
        let mut surface = Surface::new();
        surface.redraw(|log| view(&before, space, log), start);
        let times = [1000, 1020, 1040, 1060, 1180].map(|ms| (frame(start + ms * MS), AWAY));
        let ends: Vec<_> = surface
            .run(|log| view(&after, space, log), &times)
            .iter()
            .map(|step| step.x("end"))
            .collect();
        assert_eq!([ends[0], ends[4]], [from, to]);
        assert!(ends.is_sorted_by(|a, b| a < b), "{ends:?}");
    }
}

#[test]
fn a_child_lands_in_its_layout_at_rest() {
    /// At rest each half keeps its own width. In a given width they share it.
    fn halves<'a>(shown: bool, log: &'a RefCell<Log>) -> Element<'a, Message> {
        let half = |name, width| container(Probe::new(name, width, 20.0, log)).width(Length::Fill);
        let mut list = presence_row();
        if shown {
            list = list.push(
                "both",
                false,
                row![half("wide", 50.0), half("thin", 10.0)],
            );
        }
        list.into()
    }
    let start = Instant::now();
    let fresh = Surface::new().redraw(|log| halves(true, log), start);
    let mut surface = Surface::new();
    surface.redraw(|log| halves(false, log), start);
    let times = [1000, 1175, 1180].map(|ms| (frame(start + ms * MS), AWAY));
    let steps = surface.run(|log| halves(true, log), &times);
    assert_ne!(steps[1].x("thin"), fresh.x("thin"));
    assert_eq!(steps[2].x("thin"), fresh.x("thin"));
}

#[test]
fn a_tree_stays_with_its_key() {
    let born = |step: &Step| -> Vec<(&str, &str)> {
        step.drawn
            .iter()
            .map(|drawn| (drawn.name, drawn.born))
            .collect()
    };
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| items(&[A, B, C], log).into(), start);
    let turned = surface.redraw(|log| items(&[C, A, B], log).into(), start + FRAME);
    assert_eq!(
        born(&turned),
        [("c", "c"), ("a", "a"), ("b", "b")]
    );
    assert_eq!(
        turned.redraw,
        RedrawRequest::Wait,
        "a reorder is no arrival"
    );
    let swapped = surface.redraw(
        |log| items(&[A, C, B], log).into(),
        start + 2 * FRAME,
    );
    assert_eq!(
        born(&swapped),
        [("a", "a"), ("c", "c"), ("b", "b")]
    );
}

#[test]
fn a_press_does_not_pass_to_a_neighbour() {
    let twin = |name| Item(name, false, 40.0);
    let [a, b, x] = ["a", "b", "x"].map(twin);
    let first = at(20.0, 10.0);
    let second = at(70.0, 10.0);
    let start = Instant::now();

    // Reordered under the pointer with the same count.
    for (cursor, expected) in [(first, None), (second, Some("a"))] {
        let mut surface = Surface::new();
        surface.redraw(|log| items(&[a, b], log).into(), start);
        surface.step(|log| items(&[a, b], log).into(), pressed(), first);
        let step = surface.step(
            |log| items(&[b, a], log).into(),
            released(),
            cursor,
        );
        let expected: Vec<_> = expected
            .map(Message::Activated)
            .into_iter()
            .collect();
        assert_eq!(step.messages, expected);
    }

    // A new first item pushes the last one out.
    let mut surface = Surface::new();
    surface.redraw(|log| items(&[a, b], log).into(), start);
    surface.step(|log| items(&[a, b], log).into(), pressed(), first);
    let step = surface.step(
        |log| items(&[x, a], log).still(true).into(),
        released(),
        first,
    );
    assert_eq!(step.messages, []);
}

#[test]
fn a_leaving_child_gets_frames_but_no_input() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| items(&[A, B], log).into(), start);
    let over = at(20.0, 10.0);
    let key = keyboard::Event::ModifiersChanged(keyboard::Modifiers::SHIFT);
    let finger = touch::Event::FingerPressed { id: touch::Finger(1), position: Point::ORIGIN };
    let events = [
        (frame(start + 1000 * MS), over),
        (
            Event::Mouse(mouse::Event::CursorMoved { position: Point::new(20.0, 10.0) }),
            over,
        ),
        (pressed(), over),
        (released(), over),
        (Event::Keyboard(key), over),
        (Event::Touch(finger), over),
    ];
    let steps = surface.run(|log| items(&[leaving(A), B], log).into(), &events);
    assert!(
        steps
            .iter()
            .all(|step| step.messages.is_empty())
    );
    let log = surface.log.borrow();
    assert_eq!(log.input, ["b"; 5]);
    assert_eq!(log.frames, ["a", "b"]);
    assert_eq!(log.hovered.len(), 0);
    assert!(
        steps
            .iter()
            .all(|step| step.pointer == mouse::Interaction::None)
    );
}

/// Clicks at `x` 40 ms into the growth of `view`'s second child, and again at rest.
fn clicks<F>(view: F, x: f32) -> [bool; 2]
where
    F: for<'a> Fn(bool, &'a RefCell<Log>) -> Element<'a, Message>,
{
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| view(false, log), start);
    let added = start + 1000 * MS;
    let over = at(x, 10.0);
    let steps = surface.run(
        |log| view(true, log),
        &[
            (frame(added), AWAY),
            (frame(added + 40 * MS), AWAY),
            (pressed(), over),
            (released(), over),
            (frame(added + 180 * MS), AWAY),
            (pressed(), over),
            (released(), over),
        ],
    );
    [3, 6].map(|at| {
        let pointed = steps[at].pointer == mouse::Interaction::Pointer;
        assert_eq!(pointed, !steps[at].messages.is_empty());
        pointed
    })
}

#[test]
fn the_hidden_part_of_a_child_takes_no_press() {
    /// 40 ms in, 53 of its 100 px show.
    fn plate(shown: bool, log: &RefCell<Log>) -> Element<'_, Message> {
        let mut list = presence_row().push("a", false, Space::new().width(40).height(20));
        if shown {
            let content = uncover_x(Probe::new("content", 76.0, 20.0, log));
            list = list.push("b", false, container(content).padding([0, 12]));
        }
        list.into()
    }
    // The content is cut at 81, before the plate's right padding.
    assert_eq!(clicks(plate, 70.0), [true, true]);
    assert_eq!(clicks(plate, 87.0), [false, true]);

    /// Takes 100 px whatever it is given.
    fn stubborn(shown: bool, log: &RefCell<Log>) -> Element<'_, Message> {
        let mut list = presence_row().push("a", false, Space::new().width(40).height(20));
        if shown {
            let wide = Stubborn { child: Probe::new("wide", 100.0, 20.0, log).into() };
            list = list.push("b", false, Element::new(wide));
        }
        list.into()
    }
    assert_eq!(clicks(stubborn, 70.0), [true, true]);
    assert_eq!(clicks(stubborn, 110.0), [false, true]);
}

#[test]
fn a_child_that_resizes_itself_while_it_leaves_is_measured_again() {
    fn bell<'a>(leaving: bool, count: bool, log: &'a RefCell<Log>) -> Element<'a, Message> {
        let mut bell = presence_row().push("icon", false, Probe::new("icon", 16.0, 20.0, log));
        if count {
            bell = bell.push(
                "count",
                false,
                Probe::new("count", 60.0, 20.0, log),
            );
        }
        row![presence_row().push("bell", leaving, bell), Probe::new("end", 5.0, 20.0, log)].into()
    }
    let start = Instant::now();
    let changed = start + 1000 * MS;
    let times = [0, 20, 40, 60, 80, 100].map(|ms| changed + ms * MS);

    let mut surface = Surface::new();
    surface.redraw(|log| bell(false, false, log), start);
    let kept: Vec<_> = surface
        .run(
            |log| bell(true, true, log),
            &times.map(|now| (frame(now), AWAY)),
        )
        .iter()
        .map(|step| step.x("end"))
        .collect();

    let mut surface = Surface::new();
    surface.redraw(|log| bell(false, false, log), start);
    let rebuilt: Vec<_> = times
        .iter()
        .map(|&now| {
            surface
                .redraw(|log| bell(true, true, log), now)
                .x("end")
        })
        .collect();
    assert_eq!(kept, rebuilt);
    assert!(
        kept[2] > 40.0,
        "the count grew while the bell left"
    );
}

#[test]
fn it_takes_no_room_when_empty() {
    fn padded<'a>(list: &[Item], log: &'a RefCell<Log>) -> Element<'a, Message> {
        row![items(list, log).padding([3, 12]), Probe::new("end", 5.0, 20.0, log)].into()
    }
    let mut surface = Surface::new();
    let start = Instant::now();
    let empty = surface.redraw(|log| padded(&[], log), start);
    assert_eq!(empty.x("end"), 0.0);
    let (steps, end) = surface.rest(|log| padded(&[A], log), start + 1000 * MS);
    assert_eq!(steps[0].x("end"), 0.0);
    let last = steps.last().expect("a last frame");
    assert_eq!([last.x("a"), last.x("end")], [12.0, 64.0]);
    assert_eq!(last.bounds("a").map(|bounds| bounds.y), Some(3.0));
    let (steps, end) = surface.rest(|log| padded(&[leaving(A)], log), end + 1000 * MS);
    assert_eq!(
        steps
            .last()
            .expect("a last frame")
            .x("end"),
        0.0
    );
    let gone = surface.redraw(|log| padded(&[], log), end + FRAME);
    assert_eq!(gone.x("end"), 0.0);
}

fn uneven(log: &RefCell<Log>) -> [Probe<'_>; 3] {
    [("a", 40.5, 20.0), ("b", 60.0, 11.0), ("c", 30.0, 26.0)]
        .map(|(name, width, height)| Probe::new(name, width, height, log))
}

#[test]
fn at_rest_it_lays_out_like_a_row_and_a_column() {
    let padding = Padding { top: 1.0, right: 2.0, bottom: 3.0, left: 4.0 };
    let start = Instant::now();
    for align in [Alignment::Start, Alignment::Center, Alignment::End] {
        for cross in [Length::Shrink, Length::Fixed(50.0), Length::Fill] {
            let theirs = Surface::new().redraw(
                |log| {
                    row(uneven(log).map(Element::from))
                        .spacing(7)
                        .padding(padding)
                        .height(cross)
                        .align_y(align)
                        .into()
                },
                start,
            );
            let ours = Surface::new().redraw(
                |log| {
                    presence_row()
                        .extend(uneven(log).map(|probe| (probe.name, false, probe.into())))
                        .spacing(7)
                        .padding(padding)
                        .cross(cross)
                        .align(align)
                        .into()
                },
                start,
            );
            assert_eq!(ours.drawn, theirs.drawn, "{align:?} {cross:?}");

            let theirs = Surface::new().redraw(
                |log| {
                    column(uneven(log).map(Element::from))
                        .spacing(7)
                        .padding(padding)
                        .width(cross)
                        .align_x(align)
                        .into()
                },
                start,
            );
            let ours = Surface::new().redraw(
                |log| {
                    presence_column()
                        .extend(uneven(log).map(|probe| (probe.name, false, probe.into())))
                        .spacing(7)
                        .padding(padding)
                        .cross(cross)
                        .align(align)
                        .into()
                },
                start,
            );
            assert_eq!(ours.drawn, theirs.drawn, "{align:?} {cross:?}");
        }
    }
}

#[test]
fn a_column_reveals_full_width_cards_by_height() {
    fn cards<'a>(second: bool, log: &'a RefCell<Log>) -> Element<'a, Message> {
        let card = |name| {
            container(uncover_y(Probe::new(name, 90.0, 40.0, log)))
                .padding(12)
                .width(Length::Fill)
        };
        let mut list = presence_column()
            .spacing(8)
            .push(1, false, card("first"));
        if second {
            list = list.push(2, false, card("second"));
        }
        column![list, Probe::new("end", 5.0, 20.0, log)].into()
    }
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| cards(false, log), start);
    let added = start + 1000 * MS;
    let steps = surface.run(
        |log| cards(true, log),
        &[(frame(added), AWAY), (frame(added + 40 * MS), AWAY)],
    );
    let end = |step: &Step| step.bounds("end").expect("drawn").y;
    assert_eq!(end(&steps[0]), 64.0);
    assert!(end(&steps[1]) > 80.0 && end(&steps[1]) < 136.0);
    assert_eq!(
        steps[1]
            .bounds("second")
            .map(|bounds| bounds.size()),
        Some(Size::new(90.0, 40.0)),
        "the content keeps its natural size"
    );
    let (steps, _) = surface.rest(|log| cards(true, log), added + 50 * MS);
    assert_eq!(end(steps.last().expect("a last frame")), 136.0);
}

#[test]
fn an_item_held_by_its_owner_is_gone_before_it_is_dropped() {
    let mut present = vec![A, B, C];
    let mut going = Leaving::new();
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&present, log), start);

    let removed = start + 1000 * MS;
    let item = present.remove(1);
    going.push(
        item.0,
        item,
        Some(&present[0].0),
        removed,
        presence::HOLD,
    );
    let deadline = going
        .next_deadline()
        .expect("one deadline");
    // A 60 Hz surface that waits a whole frame before it starts.
    let mut now = removed;
    let mut last = 0.0;
    while now + 17 * MS < deadline {
        now += 17 * MS;
        let list: Vec<_> = going
            .merge(&present, |item| &item.0)
            .map(|(item, leaving)| Item(item.0, leaving, item.2))
            .collect();
        assert_eq!(
            list.iter()
                .map(|item| item.0)
                .collect::<String>(),
            "abc"
        );
        last = surface
            .redraw(|log| marked(&list, log), now)
            .x("end");
    }
    assert!(going.expire(deadline));
    let after = surface.redraw(|log| marked(&present, log), deadline);
    assert_eq!(after.x("end"), last);
    assert_eq!(last, 80.0);
}

#[test]
fn with_motion_off_everything_jumps() {
    let _motion = motion::isolate(motion::State { scale: 1.0, on: false });
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| reporting(&[A], log), start);
    let added = surface.redraw(|log| reporting(&[A, B], log), start + 1000 * MS);
    assert_eq!(added.redraw, RedrawRequest::Wait);
    assert_eq!(added.x("end"), 110.0);
    assert_eq!(added.messages, [Message::Extent(110.0)]);
    let after = surface.redraw(
        |log| reporting(&[A, B], log),
        start + 1000 * MS + FRAME,
    );
    assert_eq!(after.redraw, RedrawRequest::Wait);
    assert!(after.messages.is_empty());
    let removed = surface.redraw(
        |log| reporting(&[A, leaving(B)], log),
        start + 2000 * MS,
    );
    assert_eq!(removed.redraw, RedrawRequest::Wait);
    assert_eq!(removed.x("end"), 40.0);
    assert_eq!(removed.messages, [Message::Extent(40.0)]);

    let mut going = Leaving::new();
    going.push(
        "b",
        B,
        Some(&"a"),
        start,
        motion::length(presence::HOLD),
    );
    assert!(going.is_empty());
}

#[test]
fn motion_that_goes_off_lands_on_the_next_frame() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A, C], log), start);
    let changed = start + 1000 * MS;
    let list = [A, B, leaving(C)];
    surface.redraw(|log| marked(&list, log), changed);
    let half = surface.redraw(|log| marked(&list, log), changed + 50 * MS);
    assert_eq!(half.redraw, RedrawRequest::NextFrame);
    motion::set_on(false);
    let landed = surface.redraw(|log| marked(&list, log), changed + 54 * MS);
    assert_eq!(landed.x("end"), 110.0);
    let after = surface.redraw(|log| marked(&list, log), changed + 58 * MS);
    assert_eq!(after.redraw, RedrawRequest::Wait);
}

#[test]
fn a_new_motion_setting_lands_what_moves() {
    let _motion = motion::isolate(motion::State { scale: 100.0, on: true });
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A, C], log), start);
    let changed = start + 1000 * MS;
    let list = [A, B, leaving(C)];
    surface.redraw(|log| marked(&list, log), changed);
    motion::set_scale(100.0);
    let runs = surface.redraw(|log| marked(&list, log), changed + 50 * MS);
    assert!(runs.width("b") < 60.0 && runs.width("c") > 0.0);
    motion::set_scale(1.0);
    let list = [leaving(A), B, leaving(C)];
    let landed = surface.redraw(|log| marked(&list, log), changed + 54 * MS);
    assert_eq!(
        (landed.width("b"), landed.width("c")),
        (60.0, 0.0)
    );
    assert_eq!(landed.width("a"), 40.0, "it leaves only now");
    let (_, end) = surface.rest(|log| marked(&list, log), changed + 58 * MS);
    let took = end - (changed + 54 * MS);
    assert!(
        took >= motion::EXIT && took <= motion::EXIT + 3 * FRAME,
        "{took:?}"
    );
}

#[test]
fn the_scale_stretches_an_exit_and_its_hold() {
    let _motion = motion::isolate(motion::State { scale: 2.0, on: true });
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| marked(&[A, B], log), start);
    let removed = start + 1000 * MS;
    let (_, end) = surface.rest(|log| marked(&[A, leaving(B)], log), removed);
    let took = end - removed;
    assert!(took >= 240 * MS + FRAME && took < 240 * MS + 2 * FRAME);
    assert_eq!(motion::length(presence::HOLD), 340 * MS);
}

fn out_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/presence");
    fs::create_dir_all(&dir).expect("output dir");
    dir
}

const PLATE: Color = Color::from_rgba8(0x40, 0x60, 0x90, 1.0);
const DOT: Color = Color::from_rgb8(0xff, 0x90, 0x20);
const BACK: Color = Color::from_rgb8(0x10, 0x11, 0x16);

/// A 96 px pill with six 12 px dots, after a resting one.
fn pills<'a>(both: bool) -> Element<'a, Message> {
    fn quad<'a>(color: Color, radius: f32) -> impl Fn(&iced::Theme) -> container::Style + 'a {
        move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: radius.into(), ..Border::default() },
            ..container::Style::default()
        }
    }
    let pill = || {
        let dots = row((0..6).map(|_| {
            container(Space::new())
                .width(12)
                .height(12)
                .style(quad(DOT, 0.0))
                .into()
        }));
        container(uncover_x(dots))
            .padding([0, 12])
            .height(32)
            .center_y(32)
            .style(quad(PLATE, 16.0))
    };
    let mut list = presence_row()
        .spacing(8)
        .push(1, false, pill());
    if both {
        list = list.push(2, false, pill());
    }
    container(list).padding(4).into()
}

fn save(surface: &mut Surface, both: bool, now: Instant, path: &Path) -> image::RgbaImage {
    let cache = std::mem::replace(&mut surface.cache, user_interface::Cache::new());
    let mut ui = clock::at(now, || {
        UserInterface::build(pills(both), SURFACE, cache, &mut surface.renderer)
    });
    ui.update(
        &[frame(now)],
        AWAY,
        &mut surface.renderer,
        &mut clipboard::Null,
        &mut Vec::new(),
    );
    ui.draw(
        &mut surface.renderer,
        &iced::Theme::TokyoNight,
        &renderer::Style { text_color: Color::WHITE },
        AWAY,
    );
    surface.cache = ui.into_cache();
    let (width, height) = (SURFACE.width as u32, 40);
    let rgba = surface
        .renderer
        .screenshot(Size::new(width, height), 1.0, BACK);
    let image = image::RgbaImage::from_raw(width, height, rgba).expect("a full image");
    image.save(path).expect("write PNG");
    image
}

#[test]
fn a_pill_is_revealed_at_full_alpha_with_its_content_cut() {
    let dir = out_dir();
    let mut surface = Surface::new();
    let start = Instant::now();
    save(
        &mut surface,
        false,
        start,
        &dir.join("before.png"),
    );
    let added = start + 1000 * MS;
    save(&mut surface, true, added, &dir.join("start.png"));
    let half = save(
        &mut surface,
        true,
        added + 40 * MS,
        &dir.join("half.png"),
    );
    let full = save(
        &mut surface,
        true,
        added + 200 * MS,
        &dir.join("full.png"),
    );
    let is = |image: &image::RgbaImage, x: u32, y: u32, color: Color| {
        image.get_pixel(x, y).0 == color.into_rgba8()
    };
    let row = |image: &image::RgbaImage, y: u32, color: Color| {
        (100..SURFACE.width as u32)
            .filter(|&x| is(image, x, y, color))
            .count()
    };
    // The first pill ends at 100. Row 20 crosses the dots, row 8 only the plates.
    assert_eq!(row(&full, 20, DOT), 72);
    assert_eq!(row(&full, 20, PLATE), 24);
    let shown = 96.0 * out_cubic(40.0 / 180.0);
    let plate = row(&half, 20, PLATE) + row(&half, 20, DOT);
    assert!(
        (plate as f32 - shown).abs() <= 2.0,
        "{plate} px of the plate, not {shown}"
    );
    assert_eq!(
        row(&half, 20, PLATE),
        24,
        "both ends keep their padding"
    );
    assert!(
        row(&half, 8, PLATE) > 20,
        "the plate keeps its full alpha"
    );
    println!("presence renders in {}", dir.display());
}

#[test]
fn a_button_that_moves_off_a_still_pointer_loses_its_hover() {
    fn view<'a>(list: &[Item], log: &'a RefCell<Log>) -> Element<'a, Message> {
        let button = pressable(Space::new().width(40).height(20))
            .fill(PLATE, DOT)
            .on_press(Message::Activated("button"));
        items(list, log)
            .push("button", false, button)
            .into()
    }
    let start = Instant::now();
    let changed = start + 1000 * MS;
    // The button is under the pointer until the last step of the reveal, then beside it.
    for (before, after, x, times, end) in
        [(&[][..], [B], 69.5, [0, 130, 180], 90), (&[A][..], [leaving(A)], 40.5, [0, 115, 120], 20)]
    {
        let mut surface = Surface::new();
        let color = |surface: &mut Surface| {
            let rgba = surface
                .renderer
                .screenshot(Size::new(400, 20), 1.0, BACK);
            rgba.as_chunks::<4>().0[10 * 400 + end]
        };
        surface.redraw(|log| view(before, log), start);
        let mut now = changed;
        let mut redraw = RedrawRequest::Wait;
        for ms in times {
            now = changed + ms * MS;
            redraw = surface
                .step(|log| view(&after, log), frame(now), at(x, 10.0))
                .redraw;
        }
        assert_eq!(color(&mut surface), DOT.into_rgba8());
        while redraw != RedrawRequest::Wait {
            now += FRAME;
            assert!(now < changed + 1000 * MS, "never rests");
            redraw = surface
                .step(|log| view(&after, log), frame(now), at(x, 10.0))
                .redraw;
        }
        assert_eq!(color(&mut surface), PLATE.into_rgba8(), "at {x}");
    }
}

#[test]
fn a_child_that_ignores_its_length_is_cut() {
    fn view(fixed: bool, log: &RefCell<Log>) -> Element<'_, Message> {
        let mut list = presence_row();
        if fixed {
            let block = container(Space::new())
                .width(100)
                .height(20)
                .style(|_| container::Style {
                    background: Some(Background::Color(DOT)),
                    ..container::Style::default()
                });
            list = list.push(
                "fixed",
                false,
                Element::new(Stubborn { child: block.into() }),
            );
        }
        row![list, Probe::new("end", 5.0, 20.0, log)].into()
    }
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.redraw(|log| view(false, log), start);
    surface.redraw(|log| view(true, log), start + 1000 * MS);
    let step = surface.redraw(|log| view(true, log), start + 1040 * MS);
    let length = step.x("end");
    assert!(length > 40.0 && length < 60.0);
    let rgba = surface
        .renderer
        .screenshot(Size::new(400, 20), 1.0, BACK);
    let painted = rgba[..1600]
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| **pixel == DOT.into_rgba8())
        .count();
    assert_eq!(painted as f32, length);
}
