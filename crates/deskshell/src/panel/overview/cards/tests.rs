//! The gliding cards, driven at made-up instants as iced_exwlshell drives a surface.

use std::cell::Cell;

use deskshell_core::overview::lua;
use deskshell_hypr::{Address, Monitor, State as Desk, Window, Workspace, WorkspaceRef};
use deskshell_ui::Theme as ShellTheme;
use iced::advanced::clipboard;
use iced::advanced::graphics::text::Text;
use iced::advanced::renderer::Headless;
use iced::advanced::text::Paragraph as _;
use iced::widget::container;
use iced::{Background, Pixels, Vector};
use iced_test::futures::futures::executor::block_on;
use iced_test::futures::futures::stream::{self, BoxStream};
use iced_test::futures::futures::{FutureExt as _, StreamExt as _};
use iced_test::futures::subscription::into_recipes;
use iced_test::runtime::user_interface::{self, UserInterface};
use tokio::sync::watch;

use super::*;
use crate::panel::overview::{Message, OPENING, Overview};
use crate::panel::{Effect, Message as PanelMessage, Sources};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_millis(4);
const SURFACE: Size = Size::new(1280.0, 720.0);
/// A card and the space behind it.
const STEP: f32 = 273.0;

const A1: u64 = 0xa1;
const A2: u64 = 0xa2;
const B1: u64 = 0xb1;
const B2: u64 = 0xb2;
const B3: u64 = 0xb3;
const B4: u64 = 0xb4;
const NEW: u64 = 0xbb;

fn workspace_ref(id: i64) -> WorkspaceRef {
    WorkspaceRef { id: Some(id), name: id.to_string(), ..WorkspaceRef::default() }
}

fn workspace(id: i64) -> Workspace {
    Workspace { id: Some(id), name: id.to_string(), ..Workspace::default() }
}

fn window(address: u64, workspace: i64, x: i32) -> Window {
    Window {
        address: Address(address),
        at: [x, 0],
        size: [1500, 1000],
        workspace: workspace_ref(workspace),
        class: String::from("foot"),
        title: String::from("A window"),
        ..Window::default()
    }
}

fn desk() -> Desk {
    Desk {
        connected: true,
        monitors: vec![Monitor {
            name: String::from("DP-1"),
            width: 1280,
            height: 720,
            scale: 1.0,
            active_workspace: Some(workspace_ref(1)),
            ..Monitor::default()
        }],
        workspaces: vec![workspace(1), workspace(3)],
        windows: vec![
            window(A1, 1, 0),
            window(A2, 1, 1500),
            window(B1, 3, 0),
            window(B2, 3, 1500),
            window(B3, 3, 3000),
            window(B4, 3, 4500),
        ],
        active_workspace: Some(1),
        focused_monitor: Some(String::from("DP-1")),
        ..Desk::default()
    }
}

fn find(desk: &mut Desk, address: u64) -> &mut Window {
    desk.windows
        .iter_mut()
        .find(|window| window.address == Address(address))
        .expect("a window")
}

fn close(address: u64) -> impl FnOnce(&mut Desk) {
    move |desk| {
        desk.windows
            .retain(|window| window.address != Address(address));
    }
}

fn send_to(address: u64, workspace: i64, x: i32) -> impl FnOnce(&mut Desk) {
    move |desk| {
        let window = find(desk, address);
        window.workspace = workspace_ref(workspace);
        window.at[0] = x;
    }
}

fn swap(desk: &mut Desk) {
    find(desk, B1).at[0] = 1500;
    find(desk, B2).at[0] = 0;
}

fn back(desk: &mut Desk) {
    find(desk, B1).at[0] = 0;
    find(desk, B2).at[0] = 1500;
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Seen {
    place: Place,
    shown: Rectangle,
    level: Level,
}

#[derive(Default)]
struct Look {
    cards: Vec<Seen>,
    boxes: Vec<Rectangle>,
}

impl Operation for Look {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, _id: Option<&Id>, bounds: Rectangle) {
        self.boxes.push(bounds);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(state) = state.downcast_ref::<State>() {
            self.cards = state
                .slots
                .iter()
                .map(|slot| Seen { place: slot.place, shown: slot.shown, level: slot.level() })
                .collect();
        }
    }
}

/// A text of the last frame.
struct Drawn {
    /// A text that is laid out again gets a new one, because the renderer still holds the old.
    id: usize,
    size: Pixels,
    width: f32,
    clip: f32,
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    pointer: mouse::Cursor,
    shape: mouse::Interaction,
    redraw: RedrawRequest,
    seen: Vec<Seen>,
    boxes: Vec<Rectangle>,
}

impl Surface {
    fn new() -> Self {
        let renderer = block_on(iced::Renderer::new(
            iced::Font::DEFAULT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self {
            renderer,
            cache: user_interface::Cache::new(),
            pointer: mouse::Cursor::Unavailable,
            shape: mouse::Interaction::default(),
            redraw: RedrawRequest::Wait,
            seen: Vec::new(),
            boxes: Vec::new(),
        }
    }

    /// `between` runs after the rebuild and before the events.
    fn run<'a, M: 'a>(
        &mut self,
        now: Instant,
        view: impl FnOnce() -> Element<'a, M>,
        events: &[Event],
        between: impl FnOnce(),
    ) -> Vec<M> {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(now, || {
            UserInterface::build(view(), SURFACE, cache, &mut self.renderer)
        });
        between();
        let messages = self.show(&mut ui, events);
        self.cache = ui.into_cache();
        messages
    }

    /// Draws one view again and again, as between two messages. `next` sees each frame and gives
    /// the time of the one after it.
    fn live<'a, M: 'a>(
        &mut self,
        mut now: Instant,
        view: impl FnOnce() -> Element<'a, M>,
        mut next: impl FnMut(&mut Self, Instant) -> Option<Instant>,
    ) {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(now, || {
            UserInterface::build(view(), SURFACE, cache, &mut self.renderer)
        });
        loop {
            let messages = self.show(&mut ui, &[redraw(now)]);
            assert!(messages.is_empty(), "a frame sends no message");
            let Some(later) = next(self, now) else {
                break;
            };
            now = later;
        }
        self.cache = ui.into_cache();
    }

    fn show<M>(
        &mut self,
        ui: &mut UserInterface<'_, M, Theme, iced::Renderer>,
        events: &[Event],
    ) -> Vec<M> {
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            events,
            self.pointer,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, mouse_interaction, .. } = state else {
            panic!("the widgets are outdated");
        };
        self.redraw = redraw_request;
        self.shape = mouse_interaction;
        let mut look = Look::default();
        ui.operate(&self.renderer, &mut look);
        self.seen = look.cards;
        self.boxes = look.boxes;
        ui.draw(
            &mut self.renderer,
            &Theme::Dark,
            &renderer::Style { text_color: Color::WHITE },
            self.pointer,
        );
        messages
    }

    fn texts(&mut self) -> Vec<Drawn> {
        let iced::Renderer::Secondary(renderer) = &mut self.renderer else {
            panic!("not the software renderer");
        };
        renderer
            .layers()
            .iter()
            .flat_map(|layer| &layer.text)
            .flat_map(|item| item.as_slice())
            .filter_map(|text| {
                let Text::Paragraph { paragraph, clip_bounds, .. } = text else {
                    return None;
                };
                let paragraph = paragraph.upgrade()?;
                Some(Drawn {
                    id: std::ptr::from_ref(paragraph.buffer()) as usize,
                    size: paragraph.size(),
                    width: paragraph.bounds().width,
                    clip: clip_bounds.width,
                })
            })
            .collect()
    }

    fn pixels(&mut self) -> Vec<u8> {
        let size = Size::new(SURFACE.width as u32, SURFACE.height as u32);
        self.renderer
            .screenshot(size, 1.0, Color::BLACK)
    }
}

fn redraw(now: Instant) -> Event {
    Event::Window(window::Event::RedrawRequested(now))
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

/// The open overview, past the refresh of its open.
struct Rig {
    theme: ShellTheme,
    sources: Sources,
    sender: watch::Sender<Desk>,
    receiver: watch::Receiver<Desk>,
    panel: Overview,
    effects: Vec<Effect>,
    surface: Surface,
    now: Instant,
    _motion: motion::Isolated,
}

impl Rig {
    fn new() -> Self {
        Self::rested(desk())
    }

    fn rested(desk: Desk) -> Self {
        let mut rig = Self::opened(desk);
        rig.rest();
        rig.after(OPENING);
        rig.effects.clear();
        rig
    }

    /// The store filled its state after the shell got the receiver.
    fn opened(desk: Desk) -> Self {
        let (sender, receiver) = watch::channel(Desk::default());
        sender.send_replace(desk);
        let mut rig = Self {
            theme: ShellTheme::default(),
            sources: Sources::default(),
            sender,
            receiver,
            panel: Overview::default(),
            effects: Vec::new(),
            surface: Surface::new(),
            now: Instant::now() + Duration::from_secs(1),
            _motion: motion::isolate(motion::State::DEFAULT),
        };
        rig.open();
        rig
    }

    /// Each open gets a new surface.
    fn open(&mut self) {
        self.surface = Surface::new();
        let mut env = self.sources.env(&self.theme);
        env.hypr_state = Some(&self.receiver);
        let _ = clock::at(self.now, || self.panel.open(&env));
        self.send(Message::Opened);
        self.frame();
    }

    /// The messages of the panel's own subscriptions.
    fn listen(&self) -> BoxStream<'static, Message> {
        let streams = into_recipes(self.panel.subscription())
            .into_iter()
            .map(|recipe| recipe.stream(stream::pending().boxed()));
        stream::select_all(streams).boxed()
    }

    fn send(&mut self, message: Message) {
        let mut env = self.sources.env(&self.theme);
        env.hypr_state = Some(&self.receiver);
        let _ = self
            .panel
            .update_at(message, &env, &mut self.effects, self.now);
    }

    fn published(&mut self, events: &[Event], between: impl FnOnce()) -> Vec<PanelMessage> {
        let mut env = self.sources.env(&self.theme);
        env.hypr_state = Some(&self.receiver);
        let panel = &self.panel;
        self.surface
            .run(self.now, || panel.view(&env), events, between)
    }

    fn input_after(&mut self, events: &[Event], between: impl FnOnce()) -> Vec<Message> {
        self.published(events, between)
            .into_iter()
            .filter_map(|message| match message {
                PanelMessage::Overview(message) => Some(message),
                _ => None,
            })
            .collect()
    }

    fn live(&mut self, next: impl FnMut(&mut Surface, Instant) -> Option<Instant>) {
        let mut env = self.sources.env(&self.theme);
        env.hypr_state = Some(&self.receiver);
        let panel = &self.panel;
        self.surface
            .live(self.now, || panel.view(&env), next);
    }

    /// As the shell does it, each message reaches the panel before the next frame.
    fn input(&mut self, events: &[Event]) -> Vec<Message> {
        let messages = self.input_after(events, || {});
        for message in &messages {
            self.send(message.clone());
        }
        messages
    }

    fn point(&mut self, at: Point) {
        self.surface.pointer = mouse::Cursor::Available(at);
    }

    fn frame(&mut self) -> Vec<Message> {
        if self.panel.animating() {
            self.send(Message::Animate(self.now));
        }
        self.input(&[redraw(self.now)])
    }

    fn after(&mut self, time: Duration) -> Vec<Message> {
        self.now += time;
        self.frame()
    }

    fn change(&mut self, change: impl FnOnce(&mut Desk)) {
        self.sender.send_modify(change);
        self.send(Message::Changed);
        self.frame();
    }

    fn rest(&mut self) -> Duration {
        let start = self.now;
        self.frame();
        while self.surface.redraw != RedrawRequest::Wait || self.panel.animating() {
            self.after(FRAME);
            assert!(self.now < start + 2_000 * MS, "never rests");
        }
        self.now - start
    }

    fn seen(&self, address: u64) -> Seen {
        *self
            .surface
            .seen
            .iter()
            .find(|seen| seen.place.address == address)
            .expect("a card")
    }

    fn shown(&self, address: u64) -> Rectangle {
        self.seen(address).shown
    }

    fn rests(&self) -> bool {
        self.surface
            .seen
            .iter()
            .all(|seen| seen.shown == seen.place.rest && seen.level == Level::Rests)
    }

    /// Drags a card with the pointer and leaves it in the hand.
    fn drag(&mut self, address: u64, to: Point) -> Rectangle {
        let card = self.shown(address);
        let grab = Vector::new(40.0, 30.0);
        let from = card.position() + grab;
        self.point(from);
        self.input(&[moved(from), pressed()]);
        for part in [0.5, 1.0] {
            let at = from + (to - from) * part;
            self.point(at);
            self.input(&[moved(at)]);
            self.after(FRAME);
        }
        assert!(self.panel.drag().is_some());
        Rectangle::new(to - grab, card.size())
    }

    fn lane_center(&self, lane: usize) -> Point {
        let rect = self
            .panel
            .layout()
            .lane_rect(lane, self.panel.list_scroll())
            .expect("a lane");
        Point::new(
            rect.x + rect.width / 2.0,
            rect.y + rect.height / 2.0,
        )
    }
}

/// What came already.
fn heard(messages: &mut BoxStream<'static, Message>) -> Vec<Message> {
    std::iter::from_fn(|| messages.next().now_or_never()?).collect()
}

fn center(rect: Rectangle) -> Point {
    rect.center()
}

/// What is left of a way after some time, in whole physical pixels.
fn left_at(way: f32, time: Duration, scale_factor: f32) -> f32 {
    let start = Instant::now();
    let mut spring = glide(way, 0.0, start);
    spring.settle(start + time, scale_factor);
    (spring.value() * scale_factor).round() / scale_factor
}

fn left_of(way: f32, time: Duration) -> f32 {
    left_at(way, time, 1.0)
}

/// The same surface on an output with another scale.
fn scaled(scale: f64) -> Desk {
    let mut desk = desk();
    let monitor = &mut desk.monitors[0];
    monitor.scale = scale;
    monitor.width = (1280.0 * scale) as i32;
    monitor.height = (720.0 * scale) as i32;
    desk
}

#[test]
fn a_lane_closes_up_on_the_spring() {
    let mut rig = Rig::new();
    let start = rig.now;
    rig.change(close(B1));
    for frame in 0.. {
        let time = rig.now - start;
        for address in [B2, B3, B4] {
            let seen = rig.seen(address);
            let rest = seen.place.rest;
            let left = left_of(STEP, time);
            assert_eq!(
                seen.shown,
                Rectangle { x: rest.x + left, ..rest },
                "{time:?}"
            );
        }
        for address in [A1, A2] {
            assert_eq!(rig.shown(address), rig.seen(address).place.rest);
        }
        if rig.surface.redraw == RedrawRequest::Wait {
            assert!(frame > 50 && time < 260 * MS, "{time:?}");
            break;
        }
        let messages = rig.after(FRAME);
        assert!(messages.is_empty(), "{messages:?}");
        assert!(!rig.panel.animating() || time < 130 * MS);
    }
    assert!(rig.rests());
    for _ in 0..3 {
        assert!(rig.after(FRAME).is_empty());
        assert_eq!(rig.surface.redraw, RedrawRequest::Wait);
        assert!(rig.rests());
    }
    let captures = rig
        .effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Capture(_)))
        .count();
    assert_eq!(captures, 1, "one for the change, none a frame");
}

#[test]
fn cards_glide_by_the_pixels_of_their_own_output() {
    for scale in [1.25, 2.0] {
        let mut desk = scaled(scale);
        desk.monitors.push(Monitor {
            name: String::from("DP-2"),
            width: 1280,
            height: 720,
            x: 1280,
            scale: 1.0,
            ..Monitor::default()
        });
        let mut rig = Rig::rested(desk);
        let way = rig.shown(B2).x - rig.shown(B1).x;
        // The focus follows the pointer to the other output, the surface stays.
        rig.change(|desk| desk.focused_monitor = Some(String::from("DP-2")));
        rig.rest();
        let start = rig.now;
        rig.change(close(B1));
        let mut parts = 0;
        while rig.surface.redraw != RedrawRequest::Wait {
            let left = rig.shown(B4).x - rig.seen(B4).place.rest.x;
            let expected = left_at(way, rig.now - start, scale as f32);
            assert!(
                (left - expected).abs() < 0.001,
                "{left} for {expected}"
            );
            parts += usize::from(expected.fract() != 0.0);
            rig.after(FRAME);
        }
        assert!(parts > 20, "{parts}");
        assert!(rig.rests());
        assert_eq!(left_at(way, rig.now - start, scale as f32), 0.0);
        assert!(left_at(way, rig.now - start - FRAME, scale as f32) > 0.0);
    }
}

#[test]
fn a_card_flies_to_another_lane() {
    let mut rig = Rig::new();
    let from = rig.shown(B2);
    rig.change(send_to(B2, 1, 700));
    let to = rig.seen(B2).place.rest;
    assert_eq!(rig.shown(B2), from, "it starts where it was");
    assert!(to.y < from.y && to.x == from.x);
    let mut last = from;
    let mut flew = 0;
    while rig.surface.redraw != RedrawRequest::Wait {
        rig.after(FRAME);
        let seen = rig.seen(B2);
        assert!(seen.shown.y <= last.y && seen.shown.y >= to.y);
        assert_eq!((seen.shown.x, seen.shown.width), (to.x, to.width));
        flew += usize::from(seen.level == Level::Flies);
        last = seen.shown;
    }
    assert!(flew > 50, "{flew}");
    assert!(rig.rests());
}

#[test]
fn a_flying_card_stays_in_the_air_when_a_lane_moves() {
    let mut rig = Rig::new();
    rig.change(send_to(A2, 3, 700));
    rig.after(40 * MS);
    let before = rig.seen(A2);
    assert_eq!(before.level, Level::Flies);
    rig.change(|desk| {
        desk.workspaces.push(workspace(2));
        desk.windows.push(window(NEW, 2, 0));
    });
    let after = rig.seen(A2);
    assert!(after.place.rest.y > before.place.rest.y + 20.0);
    assert_eq!(
        after.shown.position(),
        before.shown.position(),
        "it lies on no lane"
    );
    let mut last = after.shown.y;
    while rig.surface.redraw != RedrawRequest::Wait {
        rig.after(FRAME);
        assert!(rig.shown(A2).y >= last);
        last = rig.shown(A2).y;
    }
    assert!(rig.rests());
}

#[test]
fn the_pointer_shape_follows_the_cards_as_drawn() {
    let mut rig = Rig::new();
    let card = rig.shown(A2);
    let gap = Point::new(card.x - 6.0, card.y + 40.0);
    let over = |rig: &Rig| rig.surface.shape == mouse::Interaction::Pointer;
    for (at, card) in [(card.center(), true), (gap, false), (Point::new(5.0, 5.0), false)] {
        rig.point(at);
        rig.frame();
        assert_eq!(over(&rig), card, "{at:?}");
    }
    // The last card slides away from the pointer over its right edge.
    let edge = Point::new(card.x + card.width - 9.0, card.y + 40.0);
    rig.point(edge);
    rig.change(close(A1));
    assert!(over(&rig));
    rig.rest();
    assert!(!over(&rig));
    assert!(!rig.shown(A2).contains(edge));
}

#[test]
fn every_card_of_a_new_order_moves_at_once() {
    let mut rig = Rig::new();
    let cards = [B1, B2, B3, B4];
    let from = cards.map(|card| rig.shown(card));
    rig.change(|desk| {
        for (card, x) in cards
            .into_iter()
            .zip([4500, 3000, 1500, 0])
        {
            find(desk, card).at[0] = x;
        }
    });
    let to = cards.map(|card| rig.seen(card).place.rest);
    assert_eq!(to[0].x - from[0].x, 3.0 * STEP);
    let mut frames = 0;
    let mut last = from;
    while rig.surface.redraw != RedrawRequest::Wait {
        assert!(rig.after(FRAME).is_empty());
        frames += 1;
        let shown = cards.map(|card| rig.shown(card));
        for index in 0..4 {
            let way = (to[index].x - from[index].x).signum();
            let step = (shown[index].x - last[index].x) * way;
            let left = (to[index].x - shown[index].x) * way;
            assert!(step >= 0.0 && left >= 0.0, "{frames}: {shown:?}");
        }
        last = shown;
    }
    assert!((60..75).contains(&frames), "{frames}");
    assert!(rig.rests());
}

#[test]
fn a_change_on_the_way_keeps_the_place_and_the_speed() {
    let mut rig = Rig::new();
    rig.change(close(B1));
    for _ in 0..15 {
        rig.after(FRAME);
    }
    let here = rig.shown(B4);
    rig.after(FRAME);
    let before = rig.shown(B4).x - here.x;
    assert!(before < -5.0, "{before}");

    let here = rig.shown(B4);
    rig.change(close(B2));
    assert_eq!(rig.shown(B4), here);
    rig.after(FRAME);
    let after = rig.shown(B4).x - here.x;
    assert!(
        (after - before).abs() < 4.0,
        "{before} then {after}"
    );

    // The third change turns it back.
    let here = rig.shown(B4);
    rig.change(|desk| {
        desk.windows.push(window(B1, 3, 0));
        desk.windows.push(window(B2, 3, 1500));
    });
    assert_eq!(rig.shown(B4), here);
    rig.after(FRAME);
    assert!(
        rig.shown(B4).x < here.x,
        "it goes on before it turns"
    );
    let rest = rig.seen(B4).place.rest;
    while rig.surface.redraw != RedrawRequest::Wait {
        rig.after(FRAME);
        assert!(rig.shown(B4).x <= rest.x);
    }
    assert!(rig.rests());
}

#[test]
fn a_dropped_card_waits_for_the_answer_and_glides_from_the_pointer() {
    let mut rig = Rig::new();
    let old = rig.shown(B3);
    let to = rig.lane_center(0) + Vector::new(-300.0, 40.0);
    let hand = rig.drag(B3, to);
    assert_eq!(rig.shown(B3), old, "the card left behind");
    rig.input(&[released()]);
    assert!(
        matches!(&rig.effects[..], [Effect::Dispatches { lua, refresh: true }]
            if lua[0] == lua::move_to_workspace(1, B3)),
        "{:?}",
        rig.effects
    );
    let start = rig.now;
    let others = [A1, A2, B1, B2, B4].map(|card| (card, rig.shown(card)));
    for _ in 0..8 {
        rig.after(FRAME);
        assert_eq!(rig.shown(B3), hand);
        assert_eq!(
            rig.surface.redraw,
            RedrawRequest::At(start + ANSWER)
        );
    }
    // The focus that comes with a move is a change of its own.
    rig.change(|desk| desk.active_window = Some(Address(B3)));
    rig.after(20 * MS);
    assert_eq!(rig.shown(B3), hand);
    for (card, place) in others {
        assert_eq!(rig.shown(card), place);
    }

    rig.change(send_to(B3, 1, 700));
    assert_eq!(rig.shown(B3), hand);
    let rest = rig.seen(B3).place.rest;
    let away = |shown: Rectangle| center(shown).distance(center(rest));
    let mut last = away(hand);
    while rig.surface.redraw != RedrawRequest::Wait {
        let card = rig.seen(B3);
        assert!(card.level == Level::Dropped || card.shown == rest);
        rig.after(FRAME);
        let now = away(rig.shown(B3));
        assert!(now <= last + 1.0, "{now} after {last}");
        last = now;
    }
    assert!(rig.rests());
    assert!(rig.now - start < 340 * MS);
}

#[test]
fn an_answer_that_never_comes_sends_the_card_back() {
    let mut rig = Rig::new();
    let old = rig.shown(B3);
    let to = rig.lane_center(0);
    let hand = rig.drag(B3, to);
    rig.input(&[released()]);
    rig.after(ANSWER - MS);
    assert_eq!(rig.shown(B3), hand);
    rig.after(MS);
    rig.after(20 * MS);
    assert!(rig.shown(B3).y > hand.y && rig.shown(B3).y < old.y);
    rig.rest();
    assert_eq!(rig.shown(B3), old);
    assert!(rig.rests());

    // With no frames in between it is back on the first one.
    rig.drag(B3, to);
    rig.input(&[released()]);
    rig.after(1_000 * MS);
    assert!(rig.rests());
}

#[test]
fn the_wait_for_an_answer_does_not_follow_the_motion_scale() {
    for scale in [0.2, 4.0] {
        let mut rig = Rig::new();
        let to = rig.lane_center(0);
        motion::set_scale(scale);
        let hand = rig.drag(B3, to);
        rig.input(&[released()]);
        rig.frame();
        assert_eq!(
            rig.surface.redraw,
            RedrawRequest::At(rig.now + ANSWER)
        );
        rig.after(ANSWER - MS);
        assert_eq!(rig.shown(B3), hand, "scale {scale}");
        rig.after(MS);
        rig.after(30 * MS);
        assert_ne!(rig.shown(B3), hand, "scale {scale}");
    }
}

#[test]
fn a_held_card_outside_the_panel_takes_the_press() {
    let mut rig = Rig::new();
    let lane = rig
        .panel
        .layout()
        .lane_rect(0, rig.panel.list_scroll())
        .expect("a lane");
    let to = Point::new(lane.x + 3.0, lane.y + lane.height / 2.0);
    let hand = rig.drag(B3, to);
    let at = hand.position() + Vector::new(4.0, 40.0);
    assert!(
        rig.panel.hit(at.x, at.y).backdrop,
        "outside the panel"
    );
    rig.input(&[released()]);
    rig.after(FRAME);
    assert_eq!(rig.shown(B3), hand);
    rig.point(at);
    rig.input(&[moved(at)]);
    assert_eq!(rig.surface.shape, mouse::Interaction::Pointer);
    let press = [pressed(), released()];
    let messages = rig.published(&press, || {});
    assert!(
        matches!(
            messages[..],
            [PanelMessage::Overview(Message::Click(B3))]
        ),
        "{messages:?}"
    );

    rig.rest();
    let messages = rig.published(&press, || {});
    assert!(
        matches!(messages[..], [PanelMessage::Backdrop]),
        "{messages:?}"
    );
}

#[test]
fn a_drop_on_nothing_glides_back_at_once() {
    let mut rig = Rig::new();
    let old = rig.shown(B3);
    let hand = rig.drag(B3, Point::new(700.0, 10.0));
    rig.input(&[released()]);
    assert!(rig.effects.is_empty());
    rig.frame();
    assert_eq!(rig.shown(B3), hand);
    rig.after(20 * MS);
    assert!(rig.shown(B3).y > hand.y);
    assert_ne!(rig.surface.redraw, RedrawRequest::Wait);
    rig.rest();
    assert_eq!(rig.shown(B3), old);
}

#[test]
fn a_dropped_card_under_the_still_pointer_is_hovered() {
    let mut rig = Rig::new();
    let to = center(rig.shown(B3)) + Vector::new(20.0, 0.0);
    rig.drag(B3, to);
    assert_eq!(rig.panel.hovered(), None, "not in the hand");
    rig.input(&[released()]);
    rig.rest();
    assert!(rig.shown(B3).contains(to));
    assert_eq!(rig.panel.hovered(), Some(B3));
}

#[test]
fn cards_that_come_and_go_do_not_disturb_the_others() {
    let mut rig = Rig::new();
    rig.change(close(B1));
    rig.after(48 * MS);
    let (second, fourth) = (rig.shown(B2), rig.shown(B4));
    rig.change(close(B3));
    assert_eq!((rig.shown(B2), rig.shown(B4)), (second, fourth));
    rig.after(FRAME);
    assert!(rig.shown(B2).x < second.x && rig.shown(B4).x < fourth.x);

    let second = rig.shown(B2);
    rig.change(|desk| desk.windows.push(window(NEW, 3, 0)));
    let new = rig.seen(NEW);
    assert_eq!(new.shown, new.place.rest, "at its place at once");
    assert_eq!(new.level, Level::New);
    assert_eq!(rig.shown(B2), second);
    let covered = center(new.shown);
    assert!(rig.shown(B2).contains(covered));
    rig.point(covered);
    let hover = rig.after(FRAME);
    assert!(
        matches!(hover[..], [Message::Hover(Some(NEW))]),
        "{hover:?}"
    );
    rig.rest();
    assert!(rig.rests());
}

#[test]
fn with_motion_off_everything_jumps() {
    let mut rig = Rig::new();
    let _off = motion::isolate(motion::State { on: false, ..motion::State::DEFAULT });
    rig.change(close(B1));
    assert!(rig.rests());
    rig.change(send_to(B2, 1, 700));
    assert!(rig.rests());
    let to = rig.lane_center(0);
    rig.drag(B3, to);
    rig.input(&[released()]);
    rig.frame();
    assert!(rig.rests(), "as before this motion");
    rig.after(FRAME);
    assert_eq!(rig.surface.redraw, RedrawRequest::Wait);
}

#[test]
fn a_change_of_the_motion_settings_lands_the_cards() {
    let settings: [fn(); 3] =
        [|| motion::set_on(false), || motion::set_scale(0.0), || motion::set_scale(3.0)];
    for (index, set) in settings.into_iter().enumerate() {
        for rebuilt in [false, true] {
            let mut rig = Rig::new();
            rig.change(close(B1));
            rig.after(40 * MS);
            assert!(!rig.rests());
            rig.now += FRAME;
            let frame = [redraw(rig.now)];
            if rebuilt {
                set();
                rig.input_after(&frame, || {});
            } else {
                rig.input_after(&frame, set);
            }
            assert!(rig.rests(), "{index}, {rebuilt}");
            assert_eq!(rig.surface.redraw, RedrawRequest::Wait);
        }

        let mut rig = Rig::new();
        let to = rig.lane_center(0);
        rig.drag(B3, to);
        rig.input(&[released()]);
        rig.after(FRAME);
        assert!(!rig.rests());
        rig.input_after(&[redraw(rig.now)], set);
        assert!(rig.rests(), "a held card too");
    }
}

#[test]
fn the_first_glide_after_a_change_of_the_motion_settings_plays() {
    let mut rig = Rig::new();
    motion::set_on(false);
    rig.change(close(B1));
    assert!(rig.rests());
    // Hyprland's switch does not redraw the overview.
    motion::set_on(true);
    let before = rig.shown(B4);
    rig.change(close(B2));
    assert_eq!(rig.shown(B4), before);
    rig.after(20 * MS);
    let (shown, rest) = (rig.shown(B4), rig.seen(B4).place.rest);
    assert!(shown.x < before.x && shown.x > rest.x);
}

#[test]
fn a_surface_without_frames_shows_the_end_when_they_return() {
    let mut rig = Rig::new();
    rig.sender.send_modify(close(B1));
    rig.send(Message::Changed);
    rig.input(&[]);
    assert!(!rig.rests());
    rig.after(600 * MS);
    assert!(rig.rests());
    assert_eq!(rig.surface.redraw, RedrawRequest::Wait);
}

#[test]
fn a_press_stays_with_its_card_while_the_order_changes() {
    let press = |at: fn(Rectangle) -> Point| {
        let mut rig = Rig::new();
        let at = at(rig.shown(B2));
        rig.point(at);
        rig.input(&[moved(at), pressed()]);
        rig.change(swap);
        rig.after(100 * MS);
        assert!(!rig.shown(B2).contains(at), "it slid away");
        (rig, at)
    };
    let (mut rig, at) = press(|card| card.center() + Vector::new(80.0, 0.0));
    assert!(rig.shown(B1).contains(at));
    let clicked = rig.input_after(&[released()], || {});
    assert!(
        matches!(clicked[..], [Message::Click(B2)]),
        "the pointer never moved: {clicked:?}"
    );

    let (mut rig, at) = press(|card| Point::new(card.x + card.width - 3.0, card.y + 50.0));
    rig.rest();
    let off = at + Vector::new(6.0, 0.0);
    rig.point(off);
    let clicked = rig.input_after(&[moved(off), released()], || {});
    assert!(
        clicked
            .iter()
            .all(|message| !matches!(message, Message::Click(_))),
        "it left the card: {clicked:?}"
    );

    let (mut rig, _) = press(|card| card.center() + Vector::new(80.0, 0.0));
    let wheel = Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
    });
    let clicked = rig.input_after(&[wheel, released()], || {});
    assert!(
        clicked
            .iter()
            .all(|message| !matches!(message, Message::Click(_))),
        "it was scrolled away: {clicked:?}"
    );
}

#[test]
fn a_drag_takes_a_gliding_card_as_it_is_drawn() {
    let mut rig = Rig::new();
    rig.change(|desk| {
        close(B1)(desk);
        find(desk, B2).size = [2400, 1000];
    });
    rig.after(40 * MS);
    let card = rig.shown(B2);
    let rest = rig.seen(B2).place.rest;
    assert!(card.x > rest.x && card.width < rest.width);
    let at = card.position() + Vector::new(20.0, 30.0);
    rig.point(at);
    rig.input(&[moved(at), pressed()]);
    let to = at + Vector::new(0.0, 12.0);
    rig.point(to);
    rig.input(&[moved(to)]);
    let drag = rig.panel.drag().expect("a drag");
    assert_eq!(drag.address, B2);
    assert_eq!(
        drag.place(),
        card + Vector::new(0.0, 12.0),
        "the hand takes it with no jump"
    );
}

#[test]
fn a_drop_counts_places_at_rest() {
    let mut rig = Rig::new();
    let to = rig.shown(B3).position() + Vector::new(20.0, 60.0);
    rig.drag(B4, to);
    rig.sender.send_modify(close(B1));
    rig.send(Message::Changed);
    rig.after(FRAME);
    rig.effects.clear();
    assert!(
        rig.shown(B3).contains(to),
        "it is still drawn there"
    );
    let rest = rig.seen(B4).place.rest;
    assert!(
        rest.contains(to),
        "the place of the dragged card itself"
    );
    rig.input(&[released()]);
    assert!(rig.effects.is_empty(), "{:?}", rig.effects);
}

#[test]
fn a_still_pointer_hears_only_of_new_cards() {
    let mut rig = Rig::new();
    let at = center(rig.shown(B3));
    rig.point(at);
    rig.input(&[moved(at)]);
    rig.rest();
    rig.change(close(B1));
    let mut hovers = Vec::new();
    let mut frames = 0;
    while rig.surface.redraw != RedrawRequest::Wait {
        for message in rig.after(FRAME) {
            let Message::Hover(card) = message else {
                panic!("{message:?}");
            };
            let under = [B2, B3, B4]
                .into_iter()
                .find(|&card| rig.shown(card).contains(at));
            assert_eq!(card, under);
            hovers.push(card);
        }
        frames += 1;
    }
    assert!(frames > 50);
    assert_eq!(hovers, [None, Some(B4)]);
}

#[test]
fn a_scroll_moves_cards_with_no_lag() {
    let mut rig = Rig::new();
    let at = center(rig.shown(B1));
    rig.point(at);
    rig.change(|desk| {
        desk.windows.push(window(0xc1, 3, 6000));
        desk.windows.push(window(0xc2, 3, 7500));
    });
    rig.rest();
    rig.change(close(B1));
    rig.after(20 * MS);
    let before = rig.seen(B4);
    let shift = before.shown.x - before.place.rest.x;
    rig.send(Message::Wheel {
        x: at.x,
        y: at.y,
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
    });
    rig.after(20 * MS);
    let after = rig.seen(B4);
    assert!(after.place.scroll > 1.0);
    assert_eq!(
        after.shown.x - after.place.rest.x,
        left_of(STEP, 40 * MS),
        "from {shift}"
    );
    rig.rest();
    assert!(rig.rests());
    rig.send(Message::Wheel {
        x: at.x,
        y: at.y,
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 },
    });
    while rig.panel.animating() {
        rig.after(FRAME);
        assert!(rig.rests());
    }
}

#[test]
fn a_shorter_strip_adds_no_motion_of_its_own() {
    let mut rig = Rig::new();
    rig.change(|desk| {
        desk.windows.push(window(0xc1, 3, 6000));
        desk.windows.push(window(0xc2, 3, 7500));
    });
    rig.rest();
    let at = center(rig.shown(B1));
    rig.send(Message::Wheel {
        x: at.x,
        y: at.y,
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -100.0 },
    });
    rig.rest();
    let end = rig.panel.lane_scroll()[1];
    let (stays, goes) = (rig.shown(0xc2), rig.shown(B3));
    rig.change(close(B4));
    assert_eq!(rig.panel.lane_scroll()[1], end - STEP);
    assert_eq!(rig.panel.lane_shown()[1], end - STEP);
    loop {
        assert_eq!(
            rig.shown(0xc2),
            stays,
            "its place on the surface is the same"
        );
        assert!(rig.shown(B3).x >= goes.x);
        if rig.surface.redraw == RedrawRequest::Wait {
            break;
        }
        rig.after(FRAME);
    }
    assert_eq!(rig.shown(B3).x, goes.x + STEP);
}

#[test]
fn a_lane_that_moves_takes_its_cards_along() {
    let mut rig = Rig::new();
    let before = rig.shown(B1);
    rig.change(|desk| desk.workspaces.push(workspace(2)));
    assert!(rig.shown(B1).y > before.y + 30.0);
    assert!(rig.rests(), "the plate and the rail jump too");
}

#[test]
fn the_gap_between_cards_stays_while_a_card_gets_wider() {
    let mut rig = Rig::new();
    let narrow = rig.shown(B2).width;
    rig.change(|desk| {
        close(B1)(desk);
        find(desk, B2).size = [2600, 1000];
    });
    let mut widths = 0;
    let mut last = narrow;
    let start = rig.shown(B2).width;
    assert!(
        (start - narrow).abs() <= 0.5,
        "half a pixel at most"
    );
    while rig.surface.redraw != RedrawRequest::Wait {
        rig.after(FRAME);
        let cards = [B2, B3, B4].map(|card| rig.shown(card));
        for pair in cards.windows(2) {
            let gap = pair[1].x - (pair[0].x + pair[0].width);
            assert!((gap - 12.0).abs() < 0.01, "{gap}");
        }
        let filled = rig.surface.boxes.iter().any(|inner| {
            (inner.x - cards[0].x).abs() < 0.01 && (inner.width - cards[0].width).abs() < 0.01
        });
        assert!(filled, "what is in the card has its width");
        widths += usize::from(cards[0].width > last);
        last = cards[0].width;
    }
    assert!(widths > 30, "{widths}");
    assert!(last > narrow + 100.0 && rig.rests());
}

#[test]
fn an_open_hears_what_the_store_learns_after_it() {
    let rig = Rig::opened(desk());
    rig.sender
        .send_modify(|desk| desk.active_window = Some(Address(A1)));
    let mut messages = rig.listen();
    assert!(
        matches!(heard(&mut messages)[..], [Message::Changed]),
        "between the open and the first look"
    );
    rig.sender.send_modify(swap);
    assert!(matches!(
        heard(&mut messages)[..],
        [Message::Changed]
    ));
    assert!(heard(&mut messages).is_empty());

    let mut rig = Rig::opened(desk());
    let mut messages = rig.listen();
    let mut hear = |rig: &mut Rig| {
        let heard = heard(&mut messages);
        for message in &heard {
            rig.send(message.clone());
        }
        rig.frame();
        heard.len()
    };
    assert_eq!(
        hear(&mut rig),
        0,
        "the open itself has read what came before it"
    );
    rig.after(40 * MS);
    let before = rig.shown(B1);
    rig.sender.send_modify(swap);
    assert_eq!(hear(&mut rig), 1);
    assert!(
        rig.shown(B1).x > before.x && rig.rests(),
        "the store was behind"
    );
}

#[test]
fn a_slow_answer_to_the_refresh_of_the_open_still_jumps() {
    let mut rig = Rig::opened(desk());
    rig.open();
    rig.after(300 * MS);
    rig.change(swap);
    assert!(rig.rests());
}

#[test]
fn every_change_jumps_until_the_refresh_of_the_open_could_answer() {
    let title = |desk: &mut Desk| find(desk, B1).title.push('!');
    for scale in [0.3, 1.0, 3.0] {
        let mut rig = Rig::opened(desk());
        motion::set_scale(scale);
        rig.open();
        rig.after(10 * MS);
        rig.change(title);
        assert!(rig.rests());
        rig.after(OPENING - 11 * MS);
        rig.change(swap);
        assert!(rig.rests(), "the answer comes second");
        rig.after(MS);
        rig.change(back);
        assert!(!rig.rests(), "scale {scale}");
        rig.rest();
        assert!(rig.rests());
    }

    // The toolkit rebuilds once for all the messages it has.
    let mut rig = Rig::opened(desk());
    rig.sender.send_modify(swap);
    rig.send(Message::Changed);
    rig.now += OPENING;
    rig.sender.send_modify(title);
    rig.send(Message::Changed);
    rig.frame();
    assert!(rig.rests(), "the older one has to jump");
    rig.change(back);
    assert!(!rig.rests());
}

#[test]
fn a_drop_ends_the_jumps_and_the_next_open_brings_them_back() {
    let mut rig = Rig::opened(desk());
    let to = rig.lane_center(0);
    let hand = rig.drag(B3, to);
    rig.input(&[released()]);
    rig.after(FRAME);
    assert_eq!(rig.shown(B3), hand);
    rig.change(send_to(B3, 1, 700));
    assert_eq!(
        rig.shown(B3),
        hand,
        "its answer moves it from the hand"
    );
    rig.after(20 * MS);
    let (shown, rest) = (rig.shown(B3), rig.seen(B3).place.rest);
    assert!(shown != hand && shown != rest);
    rig.rest();

    rig.open();
    rig.after(40 * MS);
    rig.change(swap);
    assert!(rig.rests());
}

#[test]
fn a_new_size_of_the_surface_jumps() {
    let rig = Rig::new();
    let place = |size: f32| Place {
        address: 1,
        lane: 1,
        rest: Rectangle::new(Point::new(size, size), Size::new(100.0, 100.0)),
        along: size,
        scroll: 0.0,
    };
    let strips = Rectangle::with_size(SURFACE);
    let mut tree = Tree::empty();
    let mut lay_out = |size: f32, count| {
        let mut cards = Cards::<()>::new(strips, 0.0, 1).revision(Revision { count, jump: 0 });
        cards.push(
            place(size),
            Color::BLACK,
            iced::widget::Space::new(),
        );
        let mut element = Element::from(cards);
        tree.diff(&element);
        element.as_widget_mut().layout(
            &mut tree,
            &rig.surface.renderer,
            &layout::Limits::new(Size::ZERO, Size::new(size, size)),
        );
        let slot = &tree.state.downcast_ref::<State>().slots[0];
        (slot.shown, slot.place.rest)
    };
    lay_out(400.0, 1);
    let (shown, rest) = lay_out(500.0, 2);
    assert_eq!(shown, rest, "another surface size");
}

#[test]
fn a_width_on_the_spring_lays_out_no_text() {
    for size in [[2600, 1000], [900, 1000]] {
        let mut rig = Rig::new();
        rig.change(|desk| {
            // Two cards fit, so none comes into view on the way.
            close(B3)(desk);
            close(B4)(desk);
            find(desk, B2).title = String::from("A title that is longer than any of the cards");
            find(desk, B2).size = [1900, 1000];
            desk.active_window = Some(Address(B2));
        });
        rig.rest();
        let from = rig.shown(B2).width;
        rig.sender
            .send_modify(|desk| find(desk, B2).size = size);
        rig.send(Message::Changed);
        let mut texts = Vec::new();
        let (mut widths, mut last) = (0, from);
        rig.live(|surface, now| {
            let shown = surface
                .seen
                .iter()
                .find(|seen| seen.place.address == B2)?
                .shown;
            widths += usize::from(shown.width != last);
            last = shown.width;
            let drawn = surface.texts();
            assert!(drawn.len() > 8);
            if !texts.is_empty() {
                let again = drawn
                    .iter()
                    .filter(|text| !texts.contains(&text.id))
                    .count();
                assert_eq!(again, 0, "at {last} px");
            }
            texts.clear();
            texts.extend(drawn.iter().map(|text| text.id));
            (surface.redraw != RedrawRequest::Wait).then_some(now + FRAME)
        });
        assert!(widths > 20 && (last - from).abs() > 40.0);
        let titles = rig.surface.texts();
        let titles = titles
            .iter()
            .filter(|text| text.size == Pixels(13.0));
        assert_eq!(titles.clone().count(), 4);
        for title in titles {
            assert!(
                (title.width - title.clip).abs() < 0.01,
                "at rest a line is as wide as its box"
            );
        }
    }
}

type Change = fn(&mut Desk);

/// Every frame of the second change until it rests, at its time. The first one still glides. The
/// display takes a frame each `period` and draws when it is asked to, or always.
fn frames(
    scale: f64,
    [first, second]: [Change; 2],
    period: Duration,
    always: bool,
) -> Vec<(Duration, Vec<Seen>)> {
    let mut rig = Rig::rested(scaled(scale));
    rig.change(first);
    rig.after(50 * MS);
    rig.sender.send_modify(second);
    rig.send(Message::Changed);
    let start = rig.now;
    let mut frames = Vec::new();
    rig.live(|surface, now| {
        let time = now - start;
        frames.push((time, surface.seen.clone()));
        assert!(
            frames.len() < 1_000 && time < 1_000 * MS,
            "never rests"
        );
        let vblank = start + period * (time.div_duration_f64(period) as u32 + 1);
        match surface.redraw {
            RedrawRequest::Wait => None,
            RedrawRequest::At(at) if !always => {
                assert!(at > now);
                Some(at.max(vblank))
            }
            _ => Some(vblank),
        }
    });
    frames
}

#[test]
fn the_tail_of_a_glide_draws_only_its_steps() {
    let changes: [[Change; 2]; 6] = [
        [|_| {}, |desk| close(B1)(desk)],
        [|_| {}, |desk| send_to(B2, 1, 700)(desk)],
        [
            |_| {},
            |desk| {
                close(B1)(desk);
                find(desk, B2).size = [2600, 1000];
                find(desk, A1).at[0] = 3000;
            },
        ],
        [|_| {}, |desk| find(desk, B1).size = [1505, 1000]],
        [swap, back],
        [|desk| close(A1)(desk), swap],
    ];
    for (index, change) in changes.into_iter().enumerate() {
        for scale in [1.0, 1.5] {
            let all = frames(scale, change, MS, true);
            for hertz in [60, 144, 240, 500] {
                let what = format!("change {index}, scale {scale}, {hertz} Hz");
                let period = Duration::from_secs(1) / hertz;
                let drawn = frames(scale, change, period, false);
                assert_eq!(
                    drawn.last().map(|(_, cards)| cards),
                    all.last().map(|(_, cards)| cards),
                    "{what}"
                );
                for pair in drawn.windows(2) {
                    let [(from, shown), (to, _)] = pair else {
                        unreachable!();
                    };
                    let missed = all
                        .iter()
                        .filter(|(at, _)| at > from && *at + period < *to)
                        .find(|(_, cards)| cards != shown);
                    assert!(
                        missed.is_none(),
                        "{what}: the step at {:?} waits for {to:?}",
                        missed.map(|(at, _)| at)
                    );
                }
                let repeats = drawn
                    .windows(2)
                    .filter(|pair| pair[0].1 == pair[1].1)
                    .count();
                assert!(
                    repeats <= usize::from(index == 4),
                    "{what}: {repeats} of {}, a turn may draw one twice",
                    drawn.len()
                );
            }
        }
    }
}

/// Remembers the card its tree was made for and counts the layouts.
struct Born<'a> {
    card: u64,
    layouts: &'a Cell<usize>,
}

impl<M> Widget<M, Theme, iced::Renderer> for Born<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<u64>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(self.card)
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.layouts.set(self.layouts.get() + 1);
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        tree: &Tree,
        _renderer: &mut iced::Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        assert_eq!(
            *tree.state.downcast_ref::<u64>(),
            self.card,
            "the tree of another card"
        );
    }
}

/// Two lanes of plain cards under each other.
fn plain<'a>(
    lanes: [&[u64]; 2],
    revision: u64,
    landing: Option<Landing>,
    content: impl Fn(u64) -> Element<'a, ()>,
) -> Element<'a, ()> {
    let strips = Rectangle::new(Point::new(60.0, 40.0), Size::new(300.0, 260.0));
    let mut cards = Cards::new(strips, 0.0, 8)
        .revision(Revision { count: revision, jump: 0 })
        .landing(landing);
    for (lane, addresses) in (0_u8..).zip(lanes) {
        for (index, &address) in (0_u8..).zip(addresses) {
            let along = f32::from(index) * 90.0;
            let place = Place {
                address,
                lane: i64::from(lane),
                rest: Rectangle::new(
                    Point::new(60.0 + along, 50.0 + f32::from(lane) * 140.0),
                    Size::new(80.0, 120.0),
                ),
                along,
                scroll: 0.0,
            };
            cards.push(place, Color::BLACK, content(address));
        }
    }
    Element::from(cards)
}

#[test]
fn trees_follow_their_cards() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let layouts = Cell::new(0);
    let mut surface = Surface::new();
    let start = Instant::now();
    let orders: [[&[u64]; 2]; 5] = [
        [&[1, 2, 3], &[4, 5]],
        [&[3, 1, 2], &[4, 5]],
        [&[3, 2], &[1, 5, 4]],
        [&[2], &[6, 1, 4]],
        [&[4, 1, 6, 2], &[]],
    ];
    for (revision, lanes) in (1_u32..).zip(orders) {
        let now = start + revision * 30 * MS;
        surface.run(
            now,
            || {
                plain(lanes, u64::from(revision), None, |card| {
                    Element::new(Born { card, layouts: &layouts })
                })
            },
            &[redraw(now)],
            || {},
        );
        assert_eq!(
            layouts.take(),
            lanes.concat().len(),
            "a frame of a glide lays nothing out again"
        );
        let seen: Vec<u64> = surface
            .seen
            .iter()
            .map(|seen| seen.place.address)
            .collect();
        assert_eq!(seen, lanes.concat());
    }
}

#[test]
fn the_card_under_the_pointer_is_the_one_drawn_there() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let color = |card: u64| Color::from_rgb8(36 * card as u8, 200, 90);
    let content = |card: u64| {
        container(iced::widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(color(card))),
                ..container::Style::default()
            })
            .into()
    };
    let start = Instant::now();
    let landing = Landing {
        at: start,
        address: 5,
        place: Rectangle::new(Point::new(20.0, 110.0), Size::new(80.0, 120.0)),
        waits: false,
    };
    let mut surface = Surface::new();
    surface.run(
        start,
        || plain([&[1, 2, 3], &[4, 5, 7]], 1, None, content),
        &[redraw(start)],
        || {},
    );
    let mut covered = 0;
    let mut outside = 0;
    for ms in [0, 20, 50, 90, 400] {
        let now = start + ms * MS;
        surface.run(
            now,
            || {
                plain(
                    [&[2, 6, 1, 4], &[3, 5, 7]],
                    2,
                    Some(landing),
                    content,
                )
            },
            &[redraw(now)],
            || {},
        );
        let pixels = surface.pixels();
        let mut find = |point: Point| {
            let mut find = CardAt::new(point);
            let cache = std::mem::take(&mut surface.cache);
            let mut ui = clock::at(now, || {
                UserInterface::build(
                    plain(
                        [&[2, 6, 1, 4], &[3, 5, 7]],
                        2,
                        Some(landing),
                        content,
                    ),
                    SURFACE,
                    cache,
                    &mut surface.renderer,
                )
            });
            ui.operate(&surface.renderer, &mut find);
            surface.cache = ui.into_cache();
            find.card.map(|(card, _)| card)
        };
        for x in (3..480).step_by(7) {
            for y in (3..340).step_by(7) {
                let at = 4 * (y * SURFACE.width as usize + x);
                let drawn = (pixels[at + 1] > 0).then(|| u64::from(pixels[at]).div_ceil(36));
                let point = Point::new(x as f32 + 0.5, y as f32 + 0.5);
                assert_eq!(find(point), drawn, "{ms} ms, {point:?}");
                covered += usize::from(drawn.is_some());
                outside += usize::from(drawn == Some(5) && x < 60);
            }
        }
    }
    assert!(covered > 2_000, "{covered}");
    assert!(
        outside > 20,
        "a dropped card is not cut: {outside}"
    );
}

#[test]
fn nothing_cuts_a_held_card_and_its_old_place_cuts_a_gliding_one() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let strips = Rectangle::new(Point::new(100.0, 80.0), Size::new(300.0, 200.0));
    let size = Size::new(80.0, 60.0);
    let sides = [
        ((60.0, 150.0), (45.0, 150.0)),
        ((360.0, 150.0), (375.0, 150.0)),
        ((200.0, 50.0), (200.0, 35.0)),
        ((200.0, 250.0), (200.0, 265.0)),
    ];
    for (rest, hand) in sides {
        let (rest, hand) = (
            Rectangle::new(Point::from(rest), size),
            Rectangle::new(Point::from(hand), size),
        );
        let start = Instant::now();
        let landing = Landing { at: start, address: 1, place: hand, waits: true };
        let view = |landing| {
            let mut cards = Cards::<()>::new(strips, 0.0, 1).landing(landing);
            let white = container(iced::widget::Space::new())
                .center(Length::Fill)
                .style(|_| container::background(Color::WHITE));
            let place = Place { address: 1, lane: 1, rest, along: 0.0, scroll: 0.0 };
            cards.push(place, Color::BLACK, white);
            Element::from(cards)
        };
        let mut surface = Surface::new();
        let mut drawn = |landing, after: Duration| {
            let now = start + after;
            surface.run(now, || view(landing), &[redraw(now)], || {});
            let shown = surface.seen[0].shown;
            let pixels = surface.pixels();
            let lit = |point: Point| {
                pixels[4 * (point.y as usize * SURFACE.width as usize + point.x as usize)] > 0
            };
            let (mut inside, mut outside) = (0, 0);
            for x in [0.1, 0.5, 0.9] {
                for y in [0.1, 0.5, 0.9] {
                    let point = shown.position() + Vector::new(80.0 * x, 60.0 * y);
                    match strips.contains(point) {
                        true => inside += usize::from(lit(point)),
                        false => outside += usize::from(lit(point)),
                    }
                }
            }
            (shown, inside, outside)
        };
        drawn(None, Duration::ZERO);
        for after in [Duration::ZERO, ANSWER - MS] {
            let (shown, inside, outside) = drawn(Some(landing), after);
            assert_eq!(shown, hand);
            assert_eq!(inside + outside, 9, "cut at {rest:?}");
            assert!(outside > 2);
        }
        let (shown, inside, outside) = drawn(Some(landing), ANSWER + 20 * MS);
        assert!(shown != hand && shown != rest);
        assert!(inside > 0);
        assert_eq!(outside, 0, "not cut at {rest:?}");
    }
}

#[test]
fn a_card_hides_what_it_passes_over_and_follows_the_overlap() {
    struct Covers(Vec<f32>);
    impl Operation for Covers {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }
        fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
            let state = state
                .downcast_ref::<State>()
                .expect("the cards");
            self.0 = (0..state.slots.len())
                .map(|index| state.cover(index))
                .collect();
        }
    }
    let _motion = motion::isolate(motion::State::DEFAULT);
    let glass = |_: u64| {
        container(iced::widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(Color {
                    a: 0.1,
                    ..Color::WHITE
                })),
                ..container::Style::default()
            })
            .into()
    };
    let start = Instant::now();
    let mut surface = Surface::new();
    let mut last = 0.0;
    let mut most: f32 = 0.0;
    for frame in 0..80 {
        let now = start + frame * MS * 4;
        let view = || {
            let lanes: [&[u64]; 2] = if frame == 0 { [&[1, 2], &[]] } else { [&[2, 1], &[]] };
            plain(lanes, u64::from(frame.min(1)), None, glass)
        };
        surface.run(now, view, &[redraw(now)], || {});
        let mut covers = Covers(Vec::new());
        let cache = std::mem::take(&mut surface.cache);
        let mut ui = clock::at(now, || {
            UserInterface::build(view(), SURFACE, cache, &mut surface.renderer)
        });
        ui.operate(&surface.renderer, &mut covers);
        surface.cache = ui.into_cache();
        let above = covers.0[1];
        assert_eq!(covers.0[0], 0.0, "nothing lies under it");
        assert!((above - last).abs() < 0.5, "{last} then {above}");
        (last, most) = (above, most.max(above));
        if frame == 9 {
            assert_eq!(above, 1.0);
            let pixels = surface.pixels();
            let [below, over] = [2, 1].map(|card| {
                surface
                    .seen
                    .iter()
                    .find(|seen| seen.place.address == card)
                    .expect("a card")
                    .shown
            });
            let both = below
                .intersection(&over)
                .expect("an overlap");
            let red = |x: f32| pixels[4 * (100 * SURFACE.width as usize + x as usize)];
            let alone = if both.x > over.x { over.x + 2.0 } else { over.x + over.width - 2.0 };
            assert!(red(alone) > 0);
            assert_eq!(red(both.x + both.width / 2.0), red(alone));
        }
    }
    assert_eq!((most, last), (1.0, 0.0));
}

#[test]
fn a_landed_overview_is_the_same_picture_as_a_new_one() {
    let mut rig = Rig::new();
    let to = rig.lane_center(0);
    rig.drag(B3, to);
    rig.input(&[released()]);
    rig.surface.pointer = mouse::Cursor::Unavailable;
    rig.after(FRAME);
    rig.change(|desk| {
        send_to(B3, 1, 700)(desk);
        close(B1)(desk);
        desk.windows.push(window(NEW, 3, 5000));
    });
    rig.after(30 * MS);
    rig.send(Message::Hover(None));
    let gliding = rig.surface.pixels();
    rig.rest();
    let landed = rig.surface.pixels();
    let old = std::mem::replace(&mut rig.surface, Surface::new());
    rig.rest();
    drop(old);
    assert!(landed == rig.surface.pixels());
    assert!(landed != gliding);
}
