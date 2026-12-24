//! The column with real cards, a made-up clock and a surface that takes a while to resize.

use std::sync::Arc;
use std::time::Duration;

use deskshell_apps::Snapshot;
use deskshell_notify::{Action, Command, Entry, Urgency};
use deskshell_ui::anim::motion::{self, State as Motion, isolate};
use iced::Vector;
use iced::advanced::clipboard;
use iced::advanced::renderer::Headless;
use iced::window::RedrawRequest;

use super::*;
use crate::notification;
use crate::toasts::{Request, Toasts, view};

const STEP: u64 = 4;
/// How long the compositor takes to answer a resize.
const CONFIGURE: u64 = 9;

fn entry(uid: &str) -> Arc<Entry> {
    let long = "A longer text that takes more than one line in a card of this width, so the \
                cards differ in height.";
    Arc::new(Entry {
        uid: uid.to_owned(),
        server_id: 1,
        received_at: 1,
        app_name: String::from("Chat"),
        app_icon: String::new(),
        desktop_entry: String::new(),
        category: String::new(),
        summary: uid.to_owned(),
        body: String::from(if uid == "b" { long } else { "Body text" }),
        image: None,
        urgency: Urgency::Normal,
        actions: Vec::new(),
        inline_reply: None,
        live: true,
    })
}

#[derive(Debug, Clone, PartialEq)]
struct Seen {
    uid: String,
    bounds: Rectangle,
    leaving: bool,
    alpha: f32,
}

struct Stage {
    toasts: Toasts,
    theme: deskshell_ui::Theme,
    apps: Snapshot,
    start: Instant,
    now: u64,
    renderer: Renderer,
    tree: Tree,
    /// The size the shell asked for, and the one the surface has.
    asked: u32,
    height: u32,
    lands: u64,
    resizes: Vec<(u64, u32)>,
    requests: Vec<Request>,
    messages: usize,
}

impl Stage {
    fn new(uids: &[&str]) -> Self {
        let renderer = iced::futures::executor::block_on(Renderer::new(
            iced::Font::DEFAULT,
            iced::Pixels(14.0),
            Some("tiny-skia"),
        ))
        .expect("a headless renderer");
        // The shell opens the surface with a guess.
        let guess = uids.len() as u32 * 110;
        let mut stage = Self {
            toasts: Toasts::default(),
            theme: deskshell_ui::Theme::default(),
            apps: Snapshot::default(),
            start: Instant::now(),
            now: 0,
            renderer,
            tree: Tree::empty(),
            asked: guess,
            height: guess,
            lands: 0,
            resizes: Vec::new(),
            requests: Vec::new(),
            messages: 0,
        };
        let popups: Vec<_> = uids
            .iter()
            .map(|uid| entry(uid))
            .collect();
        stage.sync(&popups);
        while stage.now < 400 {
            stage.frame();
        }
        assert_eq!(stage.height, stage.asked);
        assert!(
            !stage.frame().1,
            "a settled column asks for no frame"
        );
        stage.resizes.clear();
        stage
    }

    fn at(&self) -> Instant {
        self.start + Duration::from_millis(self.now)
    }

    fn lay_out(&mut self) -> layout::Node {
        let mut column = view::column(&self.toasts, &self.theme);
        if self.tree.tag == tree::Tag::stateless() {
            self.tree = Tree::new(&column as &dyn Widget<_, _, _>);
        }
        column.diff(&mut self.tree);
        let limits = layout::Limits::new(Size::ZERO, Size::new(WIDTH, self.height as f32));
        column.layout(&mut self.tree, &self.renderer, &limits)
    }

    fn sync(&mut self, popups: &[Arc<Entry>]) {
        let at = self.at();
        let (changed, _) = self
            .toasts
            .sync(popups, &self.theme, &self.apps, at);
        if changed {
            // What the task from `read_height` finds after the rebuild.
            let node = self.lay_out();
            let mut wanted = Wanted(None);
            view::column(&self.toasts, &self.theme).operate(
                &mut self.tree,
                Layout::new(&node),
                &self.renderer,
                &mut widget::operation::black_box(&mut wanted),
            );
            let Outcome::Some(height) = wanted.finish() else {
                panic!("the column answers");
            };
            self.take(Message::Height(height));
        }
    }

    fn take(&mut self, message: Message) {
        self.messages += 1;
        let at = self.at();
        if let Message::Height(height) = message {
            let height = height.ceil() as u32;
            if height != self.asked {
                self.asked = height;
                self.lands = self.now + CONFIGURE;
                self.resizes.push((self.now, height));
            }
            return;
        }
        self.toasts
            .update(message, &self.theme, at, &mut self.requests);
    }

    fn send(&mut self, events: &[Event], cursor: mouse::Cursor) -> (layout::Node, bool) {
        let (node, again, messages) = self.hear(events, cursor);
        for message in messages {
            self.take(message);
        }
        (node, again)
    }

    /// What the column says to the events, for `send` to act on.
    fn hear(
        &mut self,
        events: &[Event],
        cursor: mouse::Cursor,
    ) -> (layout::Node, bool, Vec<Message>) {
        let mut node = self.lay_out();
        let mut messages = Vec::new();
        let mut again = false;
        let mut column = view::column(&self.toasts, &self.theme);
        for event in events {
            let mut shell = Shell::new(&mut messages);
            column.update(
                &mut self.tree,
                event,
                Layout::new(&node),
                cursor,
                &self.renderer,
                &mut clipboard::Null,
                &mut shell,
                &Rectangle::with_size(Size::new(WIDTH, self.height as f32)),
            );
            again |= shell.redraw_request() == RedrawRequest::NextFrame;
            if shell.is_layout_invalid() {
                let limits = layout::Limits::new(Size::ZERO, Size::new(WIDTH, self.height as f32));
                node = column.layout(&mut self.tree, &self.renderer, &limits);
            }
        }
        drop(column);
        (node, again, messages)
    }

    /// Draws one frame. Says what it showed and whether another one is due.
    fn frame(&mut self) -> (Vec<Seen>, bool) {
        self.now += STEP;
        if self.now >= self.lands {
            self.height = self.asked;
        }
        self.take(Message::Due(self.at()));
        if self.toasts.animating() {
            self.take(Message::Frame(self.at()));
        }
        let redraw = Event::Window(window::Event::RedrawRequested(self.at()));
        let mut seen: Vec<Seen> = self
            .toasts
            .column()
            .map(|toast| Seen {
                uid: toast.entry().uid.clone(),
                bounds: Rectangle::with_size(Size::ZERO),
                leaving: toast.leaving(),
                alpha: toast.alpha(),
            })
            .collect();
        let offsets: Vec<f32> = self
            .toasts
            .column()
            .map(|toast| if toast.leaving() { 0.0 } else { toast.x() })
            .collect();
        let (node, again) = self.send(&[redraw], mouse::Cursor::Unavailable);
        for ((card, node), offset) in seen
            .iter_mut()
            .zip(node.children())
            .zip(offsets)
        {
            card.bounds = node.bounds() + Vector::new(offset, 0.0);
        }
        let visible = |card: &Seen| card.alpha > 0.0 && card.bounds.x < WIDTH;
        for card in seen.iter().filter(|card| visible(card)) {
            assert!(
                card.bounds.y + card.bounds.height <= self.height as f32 - EDGE,
                "{} ms: {card:?} is cut at {}",
                self.now,
                self.height
            );
        }
        (seen, again || self.toasts.animating())
    }

    /// Frames until nothing asks for one. Every card moves without a jump.
    fn play(&mut self) -> Vec<(u64, Vec<Seen>)> {
        let mut film: Vec<(u64, Vec<Seen>)> = Vec::new();
        loop {
            let (seen, again) = self.frame();
            if let Some((_, before)) = film.last() {
                for card in &seen {
                    let Some(old) = before
                        .iter()
                        .find(|old| old.uid == card.uid && old.leaving == card.leaving)
                    else {
                        continue;
                    };
                    let step = (card.bounds.y - old.bounds.y).abs();
                    assert!(
                        step < 13.0,
                        "{} ms: {} jumps {step}",
                        self.now,
                        card.uid
                    );
                }
            }
            film.push((self.now, seen));
            if !again {
                break;
            }
            assert!(film.len() < 1000, "it comes to rest");
        }
        film
    }

    /// The places of a column that never moved.
    fn rest(&self) -> Vec<(String, f32)> {
        let uids: Vec<_> = self
            .toasts
            .toasts()
            .iter()
            .map(|toast| toast.entry().uid.as_str())
            .collect();
        let popups: Vec<_> = uids
            .iter()
            .map(|uid| entry(uid))
            .collect();
        let mut toasts = Toasts::default();
        let _ = toasts.sync(&popups, &self.theme, &self.apps, self.start);
        let mut column = view::column(&toasts, &self.theme);
        let mut tree = Tree::new(&column as &dyn Widget<_, _, _>);
        let limits = layout::Limits::new(Size::ZERO, Size::new(WIDTH, 1000.0));
        let node = column.layout(&mut tree, &self.renderer, &limits);
        uids.into_iter()
            .map(str::to_owned)
            .zip(
                node.children()
                    .iter()
                    .map(|node| node.bounds().y),
            )
            .collect()
    }

    fn settle(&mut self) -> Vec<(String, f32)> {
        self.play();
        // The drop comes from its own timer, a while after the last frame that moved.
        while self.toasts.column().count() > self.toasts.toasts().len() {
            self.frame();
        }
        let (seen, again) = self.frame();
        assert!(!again, "nothing moves");
        seen.into_iter()
            .map(|card| (card.uid, card.bounds.y))
            .collect()
    }
}

fn popups(uids: &[&str]) -> Vec<Arc<Entry>> {
    uids.iter()
        .map(|uid| entry(uid))
        .collect()
}

fn y(seen: &[Seen], uid: &str) -> f32 {
    seen.iter()
        .find(|card| card.uid == uid)
        .map(|card| card.bounds.y)
        .expect("a card")
}

#[test]
fn an_exit_from_the_middle_resizes_once_and_last() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b", "c"]);
    let (before, _) = stage.frame();
    let full = stage.height;
    let start = stage.now;
    let list: Vec<_> = stage
        .toasts
        .toasts()
        .iter()
        .map(|toast| Arc::clone(&toast.entry))
        .filter(|entry| entry.uid != "b")
        .collect();
    stage.sync(&list);
    let film = stage.play();
    for (ms, seen) in &film {
        let since = ms - start;
        let b = seen.iter().find(|card| card.uid == "b");
        if since < 120 {
            let b = b.expect("it shows until it is out");
            assert_eq!(b.alpha, 1.0, "it does not fade");
            assert_eq!(b.bounds.y, y(&before, "b"));
        }
        if since <= 120 {
            assert_eq!(y(seen, "c"), y(&before, "c"), "at {since} ms");
        }
        assert_eq!(y(seen, "a"), 0.0);
    }
    assert_eq!(stage.resizes.len(), 1, "{:?}", stage.resizes);
    let (at, height) = stage.resizes[0];
    assert!(
        (300..320).contains(&(at - start)),
        "after the close-up, at {}",
        at - start
    );
    assert!(height < full);
    assert_eq!(stage.settle(), stage.rest(), "it lands exactly");
    assert_eq!(stage.resizes.len(), 1);
}

#[test]
fn an_arrival_grows_the_surface_before_anything_moves() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b"]);
    let full = stage.height;
    let start = stage.now;
    let mut list = vec![entry("n")];
    list.extend(
        stage
            .toasts
            .toasts()
            .iter()
            .map(|toast| Arc::clone(&toast.entry)),
    );
    stage.sync(&list);
    assert_eq!(
        stage.resizes.len(),
        1,
        "asked for before the first frame"
    );
    assert_eq!(stage.resizes[0].0, start);
    let mut moved = false;
    for (ms, seen) in stage.play() {
        if ms < start + CONFIGURE {
            assert_eq!(y(&seen, "a"), 0.0, "still at {} ms", ms - start);
        }
        moved |= y(&seen, "a") > 0.0 && y(&seen, "a") < y(&seen, "b") - 40.0;
        assert_eq!(y(&seen, "n"), 0.0);
    }
    assert!(moved);
    assert!(stage.height > full);
    assert_eq!(stage.settle(), stage.rest());
    assert_eq!(stage.resizes.len(), 1, "{:?}", stage.resizes);
}

#[test]
fn an_arrival_during_an_exit_grows_once_and_shrinks_once() {
    let _motion = isolate(Motion::DEFAULT);
    for gap in [0, 40, 100, 160, 280] {
        let mut stage = Stage::new(&["a", "b", "c"]);
        let full = stage.height;
        let kept: Vec<_> = stage
            .toasts
            .toasts()
            .iter()
            .map(|toast| Arc::clone(&toast.entry))
            .filter(|entry| entry.uid != "b")
            .collect();
        stage.sync(&kept);
        for _ in 0..gap / STEP {
            stage.frame();
        }
        let mut list = vec![entry("n")];
        list.extend(kept);
        stage.sync(&list);
        stage.play();
        assert_eq!(stage.settle(), stage.rest(), "after {gap} ms");
        let heights: Vec<_> = stage
            .resizes
            .iter()
            .map(|(_, height)| *height)
            .collect();
        assert_eq!(
            heights.len(),
            2,
            "after {gap} ms: {:?}",
            stage.resizes
        );
        assert!(heights[0] > full && heights[1] < heights[0]);
    }
}

#[test]
fn exits_that_overlap_shrink_the_surface_once() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b", "c"]);
    let list: Vec<_> = stage
        .toasts
        .toasts()
        .iter()
        .map(|toast| Arc::clone(&toast.entry))
        .collect();
    let start = stage.now;
    stage.sync(&list[1..]);
    for _ in 0..80 / STEP {
        stage.frame();
    }
    stage.sync(&list[2..]);
    stage.play();
    assert_eq!(stage.settle(), stage.rest());
    assert_eq!(stage.resizes.len(), 1, "{:?}", stage.resizes);
    assert!(
        stage.resizes[0].0 - start >= 380,
        "after the later one"
    );
}

#[test]
fn a_fourth_toast_pushes_one_out_and_shows_the_pill() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b", "c"]);
    let mut list = popups(&["n"]);
    list.extend(
        stage
            .toasts
            .toasts()
            .iter()
            .map(|toast| Arc::clone(&toast.entry)),
    );
    stage.sync(&list);
    stage.play();
    stage.settle();
    assert_eq!(stage.resizes.len(), 2, "{:?}", stage.resizes);
    assert_eq!(stage.toasts.hidden(), 1);

    // The newest goes, and the hidden one takes the pill's place.
    stage.resizes.clear();
    stage.sync(&list[1..]);
    stage.play();
    assert_eq!(stage.settle(), stage.rest());
    assert_eq!(stage.resizes.len(), 2, "{:?}", stage.resizes);
}

#[test]
fn every_toast_at_once_resizes_nothing() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b", "c"]);
    stage.sync(&[]);
    let start = stage.now;
    let film = stage.play();
    assert!(stage.now - start <= 124, "{}", stage.now - start);
    let (_, last) = film.last().unwrap();
    assert!(
        last.iter()
            .all(|card| card.bounds.x == WIDTH),
        "the last frame shows none of them"
    );
    assert!(
        !stage.toasts.is_empty(),
        "and the surface outlives it"
    );
    assert_eq!(stage.resizes, []);
}

#[test]
fn clearing_more_than_fits_still_shows_them_gone() {
    let _motion = isolate(Motion { scale: 0.05, on: true });
    let mut stage = Stage::new(&["a", "b", "c", "d"]);
    assert_eq!(stage.toasts.hidden(), 1);
    stage.sync(&[]);
    // One frame of a 60 Hz output later.
    stage.now += 20 - STEP;
    let (seen, _) = stage.frame();
    assert_eq!(seen.len(), 3, "the surface is still there");
    assert!(
        seen.iter()
            .all(|card| card.bounds.x == WIDTH)
    );
}

#[test]
fn a_covered_surface_grows_and_then_plays_nothing() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b"]);
    let mut list = popups(&["n"]);
    list.extend(
        stage
            .toasts
            .toasts()
            .iter()
            .map(|toast| Arc::clone(&toast.entry)),
    );
    stage.sync(&list);
    assert_eq!(
        stage.resizes.len(),
        1,
        "no frame is needed to grow"
    );
    stage.now += 500;
    list.remove(1);
    stage.sync(&list);
    stage.now += 300;
    stage.take(Message::Tick(stage.at()));
    stage.take(Message::Due(stage.at()));
    let messages = stage.messages;
    let (seen, _) = stage.frame();
    let places: Vec<_> = seen
        .iter()
        .map(|card| (card.uid.clone(), card.bounds.y))
        .collect();
    assert_eq!(places, stage.rest());
    assert!(
        seen.iter()
            .all(|card| card.alpha == 1.0 && card.bounds.x == 0.0)
    );
    assert!(!stage.frame().1, "one frame draws the end");
    assert!(stage.messages - messages < 8);
}

#[test]
fn motion_off_places_everything_in_one_frame() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b", "c"]);
    motion::set_scale(0.0);
    let kept: Vec<_> = stage
        .toasts
        .toasts()
        .iter()
        .map(|toast| Arc::clone(&toast.entry))
        .filter(|entry| entry.uid != "b")
        .collect();
    stage.sync(&kept);
    let (seen, again) = stage.frame();
    let places: Vec<_> = seen
        .into_iter()
        .map(|card| (card.uid, card.bounds.y))
        .collect();
    assert_eq!(places, stage.rest());
    assert!(!again);
    assert_eq!(stage.resizes.len(), 1);
}

const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

fn over(x: f32, y: f32) -> (Event, mouse::Cursor) {
    let position = Point::new(x, y);
    (
        Event::Mouse(mouse::Event::CursorMoved { position }),
        mouse::Cursor::Available(position),
    )
}

#[test]
fn a_leaving_card_takes_no_pointer() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a"]);
    let (moved, cursor) = over(40.0, 24.0);
    stage.send(&[moved, PRESS], cursor);
    stage.sync(&[]);
    let messages = stage.messages;
    let (dragged, cursor) = over(300.0, 24.0);
    stage.send(&[dragged, RELEASE], cursor);
    assert_eq!(
        stage.messages, messages,
        "a press it held goes nowhere"
    );
    stage.frame();
    let messages = stage.messages;
    for x in [60.0, WIDTH - 24.0] {
        let redraw = Event::Window(window::Event::RedrawRequested(stage.at()));
        stage.send(&[redraw], over(x, 24.0).1);
        let (moved, cursor) = over(x, 24.0);
        stage.send(&[moved, PRESS, RELEASE], cursor);
        let (dragged, cursor) = over(x + 200.0, 24.0);
        stage.send(&[PRESS, dragged, RELEASE], cursor);
        let column = view::column(&stage.toasts, &stage.theme);
        let node = layout::Node::with_children(
            Size::new(WIDTH, 100.0),
            vec![layout::Node::new(Size::new(WIDTH, 100.0))],
        );
        assert_eq!(
            column.mouse_interaction(
                &stage.tree,
                Layout::new(&node),
                cursor,
                &Rectangle::with_size(Size::new(WIDTH, 100.0)),
                &stage.renderer,
            ),
            mouse::Interaction::None
        );
    }
    assert_eq!(stage.messages, messages);
    assert_eq!(stage.requests, []);
}

#[test]
fn a_press_stays_with_its_card_when_one_arrives_above() {
    let _motion = isolate(Motion { scale: 0.0, on: true });
    let mut stage = Stage::new(&["a", "b", "c"]);
    let (moved, cursor) = over(60.0, 24.0);
    stage.send(&[moved, PRESS], cursor);
    let mut list = popups(&["n"]);
    list.extend(
        stage
            .toasts
            .toasts()
            .iter()
            .map(|toast| Arc::clone(&toast.entry)),
    );
    stage.sync(&list);
    assert_eq!(
        stage.toasts.column().count(),
        3,
        "as many as before"
    );
    let (seen, _) = stage.frame();
    let (_, cursor) = over(60.0, y(&seen, "a") + 24.0);
    stage.send(&[RELEASE], cursor);
    assert_eq!(
        stage.requests,
        [Request::ShowHub, Request::Notify(Command::HidePopup(String::from("a")))]
    );
}

/// The first frame that shows the cards as `wanted`.
fn until(stage: &mut Stage, wanted: impl Fn(&[Seen]) -> bool) -> Vec<Seen> {
    loop {
        let (seen, again) = stage.frame();
        if wanted(&seen) {
            return seen;
        }
        assert!(again, "it comes to that");
    }
}

/// One toast on screen, and `new` on its way in.
fn arriving(new: Arc<Entry>) -> Stage {
    let mut stage = Stage::new(&["a"]);
    let old = Arc::clone(&stage.toasts.toasts()[0].entry);
    stage.sync(&[new, old]);
    stage
}

fn shows_under(seen: &[Seen]) -> bool {
    seen[0].alpha > 0.0 && (4.0..14.0).contains(&y(seen, "a"))
}

fn closed(uid: &str) -> Request {
    Request::Notify(Command::HidePopup(uid.to_owned()))
}

#[test]
fn a_click_on_two_cards_acts_on_the_top_one() {
    let _motion = isolate(Motion::DEFAULT);
    for ready in [|seen: &[Seen]| seen[0].alpha == 0.0, shows_under] {
        let mut stage = arriving(entry("n"));
        let seen = until(&mut stage, ready);
        let at = y(&seen, "a") + 20.0;
        assert!(
            seen[0]
                .bounds
                .contains(Point::new(60.0, at))
        );
        let (moved, cursor) = over(60.0, at);
        stage.send(&[moved, PRESS], cursor);
        let running: Vec<_> = stage
            .toasts
            .toasts()
            .iter()
            .map(|toast| toast.running())
            .collect();
        assert_eq!(running, [true, false], "only that one is hovered");
        stage.send(&[RELEASE], cursor);
        assert_eq!(stage.requests, [Request::ShowHub, closed("a")]);
    }
}

#[test]
fn a_press_under_an_arrival_stays_with_its_card() {
    let _motion = isolate(Motion::DEFAULT);
    let press = || {
        let mut stage = arriving(entry("n"));
        let seen = until(&mut stage, shows_under);
        let at = y(&seen, "a") + 20.0;
        let (moved, cursor) = over(60.0, at);
        stage.send(&[moved, PRESS], cursor);
        stage.play();
        (stage, at)
    };
    let (mut stage, at) = press();
    let (seen, _) = stage.frame();
    assert!(
        seen[0]
            .bounds
            .contains(Point::new(60.0, at))
    );
    assert!(y(&seen, "a") > at, "the pressed card moved on");
    let (_, cursor) = over(60.0, at);
    stage.send(&[RELEASE], cursor);
    assert_eq!(stage.requests, [], "the new one was not pressed");
    stage.send(&[PRESS, RELEASE], cursor);
    assert_eq!(stage.requests, [Request::ShowHub, closed("n")]);

    let (mut stage, at) = press();
    let (seen, _) = stage.frame();
    let (moved, _) = over(60.0, at + 1.0);
    let (_, cursor) = over(60.0, y(&seen, "a") + 20.0);
    stage.send(&[moved, RELEASE], cursor);
    assert_eq!(stage.requests, [Request::ShowHub, closed("a")]);
}

#[test]
fn a_release_over_another_card_hovers_that_one() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a", "b"]);
    let (seen, _) = stage.frame();
    let (moved, cursor) = over(60.0, 24.0);
    stage.send(&[moved, PRESS], cursor);
    let (moved, cursor) = over(60.0, y(&seen, "b") + 24.0);
    stage.send(&[moved], cursor);
    let (_, again) = stage.send(&[RELEASE], cursor);
    assert_eq!(stage.requests, []);
    assert!(
        again,
        "a frame looks for the card under the pointer"
    );
    let redraw = Event::Window(window::Event::RedrawRequested(stage.at()));
    let (_, again) = stage.send(&[redraw], cursor);
    assert!(!again, "one is enough");
    let running: Vec<_> = stage
        .toasts
        .toasts()
        .iter()
        .map(|toast| toast.running())
        .collect();
    assert_eq!(running, [true, false]);
}

fn touched(event: fn(touch::Finger, Point) -> touch::Event, id: u64, at: Point) -> [Event; 1] {
    [Event::Touch(event(touch::Finger(id), at))]
}

fn down(id: touch::Finger, position: Point) -> touch::Event {
    touch::Event::FingerPressed { id, position }
}

fn up(id: touch::Finger, position: Point) -> touch::Event {
    touch::Event::FingerLifted { id, position }
}

#[test]
fn each_finger_taps_its_own_card() {
    let _motion = isolate(Motion::DEFAULT);
    for order in [[1, 2], [2, 1]] {
        let mut stage = Stage::new(&["a", "b"]);
        let (seen, _) = stage.frame();
        let close = |finger: u64| {
            let uid = if finger == 1 { "a" } else { "b" };
            (
                uid,
                Point::new(WIDTH - 24.0, y(&seen, uid) + 24.0),
            )
        };
        for finger in [1, 2] {
            let (_, at) = close(finger);
            stage.send(
                &touched(down, finger, at),
                mouse::Cursor::Available(at),
            );
        }
        for finger in order {
            let (uid, at) = close(finger);
            stage.send(
                &touched(up, finger, at),
                mouse::Cursor::Available(at),
            );
            assert_eq!(
                std::mem::take(&mut stage.requests),
                [closed(uid)],
                "finger {finger} of {order:?}"
            );
        }
    }
}

#[test]
fn a_lifted_finger_hovers_nothing() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["a"]);
    let at = Point::new(60.0, 24.0);
    let cursor = mouse::Cursor::Available(at);
    let redraw = Event::Window(window::Event::RedrawRequested(stage.at()));
    stage.send(&touched(down, 1, at), cursor);
    stage.send(std::slice::from_ref(&redraw), cursor);
    assert!(
        !stage.toasts.toasts()[0].running(),
        "it waits under the finger"
    );
    let (_, again) = stage.send(&touched(up, 1, at), cursor);
    assert!(again);
    stage.send(&[redraw], cursor);
    assert!(stage.toasts.toasts()[0].running());
}

#[test]
fn nothing_under_the_top_card_hears_the_pointer() {
    let _motion = isolate(Motion::DEFAULT);
    let mut new = Arc::unwrap_or_clone(entry("n"));
    new.actions = ["Open", "Later"]
        .map(|label| Action { identifier: label.to_owned(), label: label.to_owned() })
        .to_vec();
    let mut stage = arriving(Arc::new(new));
    let seen = until(&mut stage, shows_under);
    let [new, old] = &seen[..] else {
        panic!("two cards");
    };
    let shared = new
        .bounds
        .intersection(&old.bounds)
        .expect("an overlap");
    let top = stage.toasts.toasts()[1].key();
    let id = touch::Finger(1);
    let mut heard = 0;
    for x in (0..shared.width as u32).step_by(12) {
        for y in (0..shared.height as u32).step_by(6) {
            let (moved, cursor) = over(
                shared.x + x as f32 + 0.5,
                shared.y + y as f32 + 0.5,
            );
            let position = cursor.position().expect("over a card");
            let events = [
                moved,
                PRESS,
                RELEASE,
                Event::Touch(touch::Event::FingerPressed { id, position }),
                Event::Touch(touch::Event::FingerLifted { id, position }),
            ];
            for message in stage.hear(&events, cursor).2 {
                let (Message::Hover(key, _) | Message::Click(key) | Message::Entry(key, _)) =
                    message
                else {
                    panic!("{message:?} at {position:?}");
                };
                assert_eq!(key, top, "{message:?} at {position:?}");
                heard += 1;
            }
        }
    }
    assert!(heard > 100, "{heard}");
}

#[test]
fn a_card_that_leaves_keeps_its_open_text() {
    let _motion = isolate(Motion::DEFAULT);
    let mut stage = Stage::new(&["b", "c"]);
    let key = stage.toasts.toasts()[0].key();
    stage.take(Message::Entry(
        key,
        notification::Message::ToggleExpand,
    ));
    let (before, _) = stage.frame();
    stage.take(Message::Entry(key, notification::Message::Close));
    let (after, _) = stage.frame();
    assert_eq!(before[0].bounds.size(), after[0].bounds.size());
}
