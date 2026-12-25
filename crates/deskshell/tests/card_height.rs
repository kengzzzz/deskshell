//! The launcher's and the clipboard's card under frames, keys and clicks.

mod common;

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deskshell::panel::clipboard::store::Store;
use deskshell::panel::clipboard::{self, Clipboard, StoreHandle};
use deskshell::panel::launcher::{self, Item, Launcher, Usage};
use deskshell::panel::{Effect, Message, Sources};
use deskshell_core::launcher::query::Mode;
use deskshell_ui::{Theme, fonts};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::operation::{Scrollable, scrollable as scroll_op};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{clipboard as iced_clipboard, mouse};
use iced::keyboard::{self, Key, key};
use iced::widget::scrollable::AbsoluteOffset;
use iced::window::{self, RedrawRequest};
use iced::{Color, Element, Event, Pixels, Point, Rectangle, Size, Vector};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const SIZE: Size = Size::new(1280.0, 720.0);
const TOP: f32 = 144.0;
const LAUNCHER: f32 = 680.0;
const CLIPBOARD: f32 = 1040.0;
const BARE: f32 = 72.0;
const FULL: f32 = 507.0;
const EMPTY: f32 = 147.0;
const ROW: f32 = 60.0;
const FIRST_ROW: f32 = TOP + 8.0 + 56.0 + 8.0 + 1.0 + 8.0;

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    width: f32,
}

struct Frame {
    redraw: RedrawRequest,
    messages: Vec<Message>,
    interaction: mouse::Interaction,
    height: f32,
    offset: Option<f32>,
}

struct Probe {
    width: f32,
    height: f32,
    offset: Option<f32>,
}

impl Operation for Probe {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, _id: Option<&Id>, bounds: Rectangle) {
        if bounds.width == self.width && bounds.y == TOP {
            self.height = self.height.max(bounds.height);
        }
    }

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        _bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        self.offset.get_or_insert(translation.y);
    }
}

/// Where the first piece with this text is.
struct Find<'a>(&'a str, Option<Rectangle>);

impl Operation for Find<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        if text == self.0 {
            self.1.get_or_insert(bounds);
        }
    }
}

impl Surface {
    fn new(width: f32) -> Self {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
        drop(system);
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .unwrap();
        Self { renderer, cache: user_interface::Cache::new(), width }
    }

    fn run(
        &mut self,
        view: Element<'_, Message>,
        event: Event,
        at: Option<Point>,
        png: Option<&Path>,
    ) -> (Frame, Vec<u8>) {
        let cursor = at.map_or(
            mouse::Cursor::Unavailable,
            mouse::Cursor::Available,
        );
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(view, SIZE, cache, &mut self.renderer);
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            &[event],
            cursor,
            &mut self.renderer,
            &mut iced_clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, mouse_interaction, .. } = state else {
            panic!("the widgets are outdated");
        };
        let mut probe = Probe { width: self.width, height: 0.0, offset: None };
        ui.operate(&self.renderer, &mut probe);
        let mut pixels = Vec::new();
        if let Some(png) = png {
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                cursor,
            );
            let size = Size::new(SIZE.width as u32, SIZE.height as u32);
            let wall = Color::from_rgb8(0x3a, 0x4a, 0x6b);
            pixels = self
                .renderer
                .screenshot(size, 1.0, wall);
            image::save_buffer(
                png,
                &pixels,
                size.width,
                size.height,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
        self.cache = ui.into_cache();
        let frame = Frame {
            redraw: redraw_request,
            messages,
            interaction: mouse_interaction,
            height: probe.height,
            offset: probe.offset,
        };
        (frame, pixels)
    }

    fn frame(&mut self, view: Element<'_, Message>, now: Instant, at: Option<Point>) -> Frame {
        self.run(view, redraw(now), at, None).0
    }

    fn send(&mut self, view: Element<'_, Message>, event: Event, at: Point) -> Frame {
        self.run(view, event, Some(at), None).0
    }

    /// What events bring that all reach one view, as they do when the shell was busy.
    fn batch(
        &mut self,
        view: Element<'_, Message>,
        events: &[Event],
        at: Option<Point>,
    ) -> Vec<Message> {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(view, SIZE, cache, &mut self.renderer);
        let mut messages = Vec::new();
        let _ = ui.update(
            events,
            at.map_or(
                mouse::Cursor::Unavailable,
                mouse::Cursor::Available,
            ),
            &mut self.renderer,
            &mut iced_clipboard::Null,
            &mut messages,
        );
        self.cache = ui.into_cache();
        messages
    }

    fn operate(&mut self, view: Element<'_, Message>, operation: &mut dyn Operation) {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(view, SIZE, cache, &mut self.renderer);
        ui.operate(&self.renderer, operation);
        self.cache = ui.into_cache();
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

fn moved(position: Point) -> Event {
    Event::Mouse(mouse::Event::CursorMoved { position })
}

fn wheel() -> Event {
    Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
    })
}

/// `\n` is Enter and `\u{8}` is Backspace.
fn typed(letter: char) -> Event {
    let text = letter.to_string();
    let key = match letter {
        '\n' => Key::Named(key::Named::Enter),
        '\u{8}' => Key::Named(key::Named::Backspace),
        ' ' => Key::Named(key::Named::Space),
        _ => Key::Character(text.as_str().into()),
    };
    Event::Keyboard(keyboard::Event::KeyPressed {
        modified_key: key.clone(),
        key,
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: Some(text.into()),
        repeat: false,
    })
}

fn out_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/card-height");
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// One pixel row between two columns that hold only the card, or only its shadow.
fn is_plain(pixels: &[u8], y: usize, from: usize, to: usize) -> bool {
    let at = |x: usize| {
        let start = (y * SIZE.width as usize + x) * 4;
        &pixels[start..start + 4]
    };
    (from..to).all(|x| at(x) == at(from))
}

struct Launch {
    theme: Theme,
    sources: Sources,
    launcher: Launcher,
    surface: Surface,
}

impl Launch {
    fn new() -> Self {
        let mut launch = Self {
            theme: Theme::default(),
            sources: common::sources(None, Usage::default()),
            launcher: Launcher::default(),
            surface: Surface::new(LAUNCHER),
        };
        launch.open();
        launch
    }

    fn open(&mut self) {
        self.surface = Surface::new(LAUNCHER);
        let _ = self
            .launcher
            .open(&self.sources.env(&self.theme));
    }

    fn update(&mut self, message: launcher::Message) {
        let env = self.sources.env(&self.theme);
        let _ = self
            .launcher
            .update(message, &env, &mut Vec::new());
    }

    fn input(&mut self, text: &str) {
        self.update(self.launcher.typed(text.to_owned()));
    }

    fn frame(&mut self, now: Instant, at: Option<Point>) -> Frame {
        let view = self
            .launcher
            .view(&self.sources.env(&self.theme));
        self.surface.frame(view, now, at)
    }

    fn send(&mut self, event: Event, at: Point) -> Frame {
        let view = self
            .launcher
            .view(&self.sources.env(&self.theme));
        self.surface.send(view, event, at)
    }

    fn batch(&mut self, events: &[Event]) -> Vec<Effect> {
        self.batch_at(events, None)
    }

    fn batch_at(&mut self, events: &[Event], at: Option<Point>) -> Vec<Effect> {
        let view = self
            .launcher
            .view(&self.sources.env(&self.theme));
        let mut effects = Vec::new();
        for message in self.surface.batch(view, events, at) {
            let Message::Launcher(message) = message else {
                panic!("{message:?}");
            };
            let env = self.sources.env(&self.theme);
            let _ = self
                .launcher
                .update(message, &env, &mut effects);
        }
        effects
    }

    fn rest(&mut self, start: Instant) -> f32 {
        (0..400)
            .map(|frame| self.frame(start + frame * FRAME, None))
            .inspect(|frame| assert!(frame.messages.is_empty()))
            .find(|frame| frame.redraw == RedrawRequest::Wait)
            .expect("the card never rests")
            .height
    }
}

fn row(index: usize) -> Point {
    Point::new(640.0, FIRST_ROW + index as f32 * ROW + 30.0)
}

#[test]
fn typing_changes_the_rows_at_once_and_the_card_follows() {
    let mut launch = Launch::new();
    let start = Instant::now();
    let opened = launch.frame(start, None);
    assert_eq!(
        (opened.height, opened.redraw),
        (BARE, RedrawRequest::Wait)
    );

    launch.input(">");
    assert!(launch.launcher.items().len() > 7);
    let first = launch.frame(start, None);
    assert_eq!(
        (first.height, first.redraw),
        (BARE, RedrawRequest::NextFrame)
    );
    let mid = launch
        .frame(start + 45 * MS, None)
        .height;
    assert!(mid > 200.0 && mid < 350.0, "{mid}");
    assert_eq!(launch.rest(start + 45 * MS), FULL);

    launch.input("lock");
    let rows = launch.launcher.items().len();
    assert!((1..6).contains(&rows), "{rows}");
    let cut = launch.frame(start + 500 * MS, None);
    assert_eq!(
        (cut.height, cut.redraw),
        (FULL, RedrawRequest::NextFrame)
    );
    assert_eq!(
        launch.rest(start + 500 * MS),
        FULL - (7 - rows) as f32 * ROW
    );
}

#[test]
fn the_launcher_opens_and_reopens_at_rest() {
    let mut launch = Launch::new();
    let start = Instant::now();
    for _ in ["opened", "opened again"] {
        let frame = launch.frame(start, None);
        assert_eq!(
            (frame.height, frame.redraw),
            (BARE, RedrawRequest::Wait)
        );
        launch.input(">");
        launch.frame(start, None);
        launch.frame(start + 30 * MS, None);
        launch.open();
    }
}

#[test]
fn a_row_takes_the_pointer_once_the_card_reaches_it() {
    let mut launch = Launch::new();
    let start = Instant::now();
    launch.frame(start, None);
    launch.input(">");
    launch.frame(start, None);
    let mid = launch
        .frame(start + 45 * MS, None)
        .height;
    assert!(TOP + mid > row(1).y + 30.0 && TOP + mid < row(5).y - 30.0);

    let hidden = launch.send(moved(row(5)), row(5));
    assert!(hidden.messages.is_empty());
    assert_ne!(hidden.interaction, mouse::Interaction::Pointer);
    assert_eq!(
        launch.send(wheel(), row(5)).redraw,
        RedrawRequest::Wait
    );
    assert!(matches!(
        launch.send(press(), row(5)).messages[..],
        [Message::Backdrop]
    ));

    let shown = launch.send(moved(row(1)), row(1));
    assert!(matches!(
        shown.messages[..],
        [Message::Launcher(launcher::Message::Hover { index: 1, .. })]
    ));
    assert_eq!(shown.interaction, mouse::Interaction::Pointer);
    assert!(matches!(
        launch.send(press(), row(1)).messages[..],
        [Message::Launcher(launcher::Message::Click { index: 1, alternate: false })]
    ));
    assert_eq!(
        launch.send(wheel(), row(1)).redraw,
        RedrawRequest::NextFrame
    );

    // The wheel's ease reports each step, so `rest` does not fit here.
    for frame in 0..200 {
        launch.frame(start + 45 * MS + frame * FRAME, None);
    }
    assert!(matches!(
        launch.send(press(), row(5)).messages[..],
        [Message::Launcher(launcher::Message::Click { .. })]
    ));
}

#[test]
fn the_hover_waits_for_the_edge() {
    let mut launch = Launch::new();
    let start = Instant::now();
    launch.input("lock");
    let at = row(5);
    launch.frame(start, Some(at));
    launch.send(moved(at), at);
    launch.update(launcher::Message::SetMode(Mode::Commands));
    let mut reached = false;
    for frame in 0..80 {
        let frame = launch.frame(start + frame * FRAME, Some(at));
        let inside = at.y < TOP + frame.height - 8.0;
        let hover = frame.messages.iter().any(|message| {
            matches!(
                message,
                Message::Launcher(launcher::Message::Hover { index: 5, .. })
            )
        });
        assert_eq!(hover, inside && !reached, "{}", frame.height);
        reached = inside;
    }
    assert!(reached);
}

#[test]
fn keys_scroll_to_the_last_row_while_the_card_grows() {
    let mut launch = Launch::new();
    let start = Instant::now();
    launch.frame(start, None);
    launch.input(">");
    let first = launch.frame(start, None);
    assert_eq!(first.offset, Some(0.0));
    for message in first.messages {
        let Message::Launcher(message) = message else {
            panic!("{message:?}");
        };
        launch.update(message);
    }
    launch.update(launcher::Message::Move(-1));
    let count = launch.launcher.items().len();
    assert_eq!(launch.launcher.selected(), count - 1);
    let end = count as f32 * ROW - 2.0 - 418.0;
    assert_eq!(launch.launcher.scroll(), end);
    let mut reveal = scroll_op::scroll_to::<()>(
        Id::new("launcher-list"),
        AbsoluteOffset { x: None, y: Some(end) },
    );
    let view = launch
        .launcher
        .view(&launch.sources.env(&launch.theme));
    launch
        .surface
        .operate(view, &mut reveal);
    let mid = launch.frame(start + 30 * MS, None);
    assert!(mid.height > BARE && mid.height < FULL);
    assert_eq!(mid.offset, Some(end));
    assert_eq!(launch.rest(start + 30 * MS), FULL);
}

#[test]
fn the_plate_ends_at_the_edge_and_no_row_shows_below_it() {
    let mut launch = Launch::new();
    let start = Instant::now();
    launch.frame(start, None);
    launch.input(">");
    launch.frame(start, None);
    for (name, ms) in [("early", 25), ("mid", 45), ("late", 90)] {
        let view = launch
            .launcher
            .view(&launch.sources.env(&launch.theme));
        let (frame, pixels) = launch.surface.run(
            view,
            redraw(start + ms * MS),
            None,
            Some(&out_dir().join(format!("launcher-{name}.png"))),
        );
        let edge = (TOP + frame.height) as usize;
        let (from, to) = (330, 950);
        assert!(
            (TOP as usize + 80..edge - 8).any(|y| !is_plain(&pixels, y, from, to)),
            "rows show inside"
        );
        for y in edge - 8..SIZE.height as usize {
            assert!(is_plain(&pixels, y, from, to), "{name} {y}");
        }
        let rgb = |y: usize| {
            let start = (y * SIZE.width as usize + 640) * 4;
            [pixels[start], pixels[start + 1], pixels[start + 2]]
        };
        assert_eq!(rgb(edge - 2), rgb(edge - 4), "the plate");
        assert_ne!(
            rgb(edge - 1),
            rgb(edge - 2),
            "the plate's own border"
        );
        assert_ne!(rgb(edge), rgb(edge - 2), "the wallpaper");
    }
}

/// `keys` in one batch, after `before` was typed slowly, against every key on its own.
fn assert_batch(before: &str, keys: &str) {
    let mut slow = Launch::new();
    let mut quick = Launch::new();
    for launch in [&mut slow, &mut quick] {
        for key in before.chars() {
            launch.batch(&[typed(key)]);
        }
    }
    let events: Vec<Event> = keys.chars().map(typed).collect();
    let expected: Vec<Effect> = events
        .iter()
        .flat_map(|event| slow.batch(std::slice::from_ref(event)))
        .collect();
    let effects = quick.batch(&events);
    let state = |launch: &Launch| -> (Mode, String, Vec<Item>) {
        (
            launch.launcher.mode(),
            launch.launcher.text().to_owned(),
            launch
                .launcher
                .items()
                .cloned()
                .collect(),
        )
    };
    assert_eq!(
        state(&quick),
        state(&slow),
        "{before:?} then {keys:?}"
    );
    assert_eq!(effects, expected, "{before:?} then {keys:?}");
}

#[test]
fn keys_in_one_batch_do_what_they_do_one_by_one() {
    for keys in [
        ">p",
        ">power menu",
        ">power menu\n",
        ">\u{8}x",
        ">p\u{8}\u{8}x",
        "@k",
        "@k fi",
        "@k  fi",
        "@k \u{8}x",
        "@\nfoot",
        "!yt",
        "!yt\ncats",
        "!yt\ncats\n",
        "!yt\n\u{8}gh",
        "fire",
    ] {
        assert_batch("", keys);
    }
}

#[test]
fn a_backspace_in_a_batch_goes_by_what_the_field_holds_then() {
    assert_batch(">", "p\u{8}");
    assert_batch(">", "p\u{8}\u{8}");
    assert_batch(">", "\u{8}p");
}

#[test]
fn a_backspace_in_one_batch_with_a_click_on_a_mode_steps_back() {
    let mode = |at: Point, keys: &[Event]| {
        let mut launch = Launch::new();
        launch.batch_at(&[&[press(), release()], keys].concat(), Some(at));
        launch.launcher.mode()
    };
    let commands = (300..980)
        .step_by(10)
        .map(|x| Point::new(x as f32, TOP + BARE / 2.0))
        .find(|&at| mode(at, &[]) == Mode::Commands)
        .expect("the button");
    assert_eq!(mode(commands, &[typed('\u{8}')]), Mode::Apps);
}

#[test]
fn two_backspaces_over_the_last_letter_step_back_once() {
    assert_batch(">p", "\u{8}\u{8}");
    assert_batch("@k p", "\u{8}\u{8}");
    assert_batch("@k p", "\u{8}\u{8}\u{8}");
    assert_batch("!yt\nc", "\u{8}\u{8}x");
}

struct Clip {
    theme: Theme,
    sources: Sources,
    panel: Clipboard,
    surface: Surface,
    dir: PathBuf,
}

impl Clip {
    fn new(name: &str) -> Self {
        let texts = [1, 2, 3, 4, 5, 6, 7, 8, 9].map(|number| format!("copied text {number}"));
        Self::of(name, &texts.each_ref().map(String::as_str))
    }

    /// The last text is the newest entry.
    fn of(name: &str, texts: &[&str]) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "card-height-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let mut store = Store::open(&dir);
        for text in texts {
            store.add(
                0,
                vec![(
                    String::from("text/plain;charset=utf-8"),
                    text.as_bytes().to_vec(),
                )],
            );
        }
        drop(store);
        let store = Some(StoreHandle::start(dir.clone()).unwrap());
        Self {
            theme: Theme::default(),
            sources: Sources { clipboard: clipboard::Config { store }, ..Sources::default() },
            panel: Clipboard::default(),
            surface: Surface::new(CLIPBOARD),
            dir,
        }
    }

    fn open(&mut self) {
        self.surface = Surface::new(CLIPBOARD);
        let _ = self
            .panel
            .open(&self.sources.env(&self.theme));
    }

    fn update(&mut self, message: clipboard::Message) {
        let env = self.sources.env(&self.theme);
        let _ = self
            .panel
            .update(message, &env, &mut Vec::new());
    }

    fn input(&mut self, text: &str) {
        self.update(clipboard::Message::Input(text.to_owned()));
    }

    async fn listed(&mut self, sequence: u64) {
        let store = self
            .sources
            .clipboard
            .store
            .clone()
            .unwrap();
        let entries = clipboard::list(store).await;
        self.update(clipboard::Message::Listed { sequence, entries });
    }

    fn frame(&mut self, now: Instant) -> Frame {
        let view = self
            .panel
            .view(&self.sources.env(&self.theme));
        self.surface.frame(view, now, None)
    }

    fn send(&mut self, event: Event, at: Point) -> Frame {
        let view = self
            .panel
            .view(&self.sources.env(&self.theme));
        self.surface.send(view, event, at)
    }

    fn rest(&mut self, start: Instant) -> f32 {
        (0..400)
            .map(|frame| self.frame(start + frame * FRAME))
            .inspect(|frame| assert!(frame.messages.is_empty()))
            .find(|frame| frame.redraw == RedrawRequest::Wait)
            .expect("the card never rests")
            .height
    }
}

impl Clip {
    fn center(&mut self, text: &str) -> Point {
        let view = self
            .panel
            .view(&self.sources.env(&self.theme));
        let mut find = Find(text, None);
        self.surface.operate(view, &mut find);
        find.1.expect(text).center()
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test]
async fn the_list_of_an_opening_arrives_without_motion() {
    let mut clip = Clip::new("opening");
    let start = Instant::now();
    for sequence in 1..=2 {
        clip.open();
        let opened = clip.frame(start);
        assert_eq!(opened.redraw, RedrawRequest::Wait);
        assert_eq!(
            opened.height,
            if sequence == 1 { EMPTY } else { FULL }
        );
        clip.listed(sequence).await;
        let listed = clip.frame(start);
        assert_eq!(
            (listed.height, listed.redraw),
            (FULL, RedrawRequest::Wait)
        );
    }
}

#[tokio::test]
async fn the_clipboard_follows_a_query_and_back() {
    let mut clip = Clip::new("query");
    let start = Instant::now();
    clip.open();
    clip.listed(1).await;
    clip.frame(start);

    clip.input("nothing like this");
    assert!(clip.panel.filtered().is_empty());
    let first = clip.frame(start);
    assert_eq!(
        (first.height, first.redraw),
        (FULL, RedrawRequest::NextFrame)
    );
    let mid = clip.frame(start + 45 * MS).height;
    assert!(mid > 250.0 && mid < 400.0, "{mid}");
    assert_eq!(clip.rest(start + 45 * MS), EMPTY);

    let start = start + 500 * MS;
    clip.input("");
    assert_eq!(clip.panel.filtered().len(), 9);
    assert_eq!(clip.frame(start).height, EMPTY);
    let mid = clip.frame(start + 45 * MS).height;
    assert!(mid > 250.0 && mid < 400.0, "{mid}");

    let copy = Point::new(1120.0, TOP + FULL - 8.0 - 20.0);
    let sixth = Point::new(300.0, FIRST_ROW + 5.0 * ROW + 30.0);
    for at in [copy, sixth] {
        let hidden = clip.send(press(), at);
        assert!(
            matches!(hidden.messages[..], [Message::Backdrop]),
            "{:?}",
            hidden.messages
        );
        assert!(
            clip.send(release(), at)
                .messages
                .is_empty()
        );
    }
    let first_row = Point::new(300.0, FIRST_ROW + 30.0);
    assert!(matches!(
        clip.send(press(), first_row).messages[..],
        [Message::Clipboard(clipboard::Message::Select(0))]
    ));

    assert_eq!(clip.rest(start + 45 * MS), FULL);
    assert!(
        clip.send(press(), copy)
            .messages
            .is_empty()
    );
    assert!(matches!(
        clip.send(release(), copy).messages[..],
        [Message::Clipboard(clipboard::Message::Copy)]
    ));
}

#[tokio::test]
async fn a_growing_clipboard_shows_nothing_outside_its_plate() {
    let mut clip = Clip::new("render");
    let start = Instant::now();
    clip.open();
    clip.listed(1).await;
    clip.frame(start);
    clip.input("nothing like this");
    clip.rest(start);
    let start = start + 500 * MS;
    clip.input("");
    clip.frame(start);
    for (name, ms) in [("early", 25), ("mid", 45), ("late", 90)] {
        let view = clip
            .panel
            .view(&clip.sources.env(&clip.theme));
        let (frame, pixels) = clip.surface.run(
            view,
            redraw(start + ms * MS),
            None,
            Some(&out_dir().join(format!("clipboard-{name}.png"))),
        );
        let edge = (TOP + frame.height) as usize;
        for y in edge - 8..SIZE.height as usize {
            assert!(is_plain(&pixels, y, 160, 1120), "{name} {y}");
        }
    }
}

#[tokio::test]
async fn a_press_on_open_or_copy_stays_with_its_button() {
    let mut clip = Clip::of(
        "press",
        &["copied text", "https://example.org/docs"],
    );
    clip.open();
    clip.listed(1).await;
    clip.frame(Instant::now());
    let (open, copy) = (clip.center("Open"), clip.center("Copy"));
    let mut through = |from: usize, target: Point, to: Point| {
        clip.update(clipboard::Message::Select(from));
        clip.send(moved(target), target);
        clip.send(press(), target);
        clip.update(clipboard::Message::Select(1 - from));
        clip.send(moved(to), to);
        clip.send(release(), to).messages
    };
    let sent = through(0, open, copy);
    assert!(sent.is_empty(), "from Open to Copy: {sent:?}");
    let sent = through(1, copy, open);
    assert!(sent.is_empty(), "from Copy to Open: {sent:?}");
    for from in [0, 1] {
        let sent = through(from, copy, copy);
        assert!(
            matches!(
                sent[..],
                [Message::Clipboard(clipboard::Message::Copy)]
            ),
            "{from}: {sent:?}"
        );
    }
}

#[tokio::test]
async fn a_double_click_on_remove_opens_no_link() {
    let mut clip = Clip::of(
        "remove",
        &["https://example.org/docs", "copied text"],
    );
    clip.open();
    clip.listed(1).await;
    clip.frame(Instant::now());
    let remove = clip.center("delete");
    let mut sent = Vec::new();
    for entry in [0, 1] {
        clip.update(clipboard::Message::Select(entry));
        clip.send(moved(remove), remove);
        clip.send(press(), remove);
        sent.extend(clip.send(release(), remove).messages);
    }
    assert!(
        matches!(
            sent[..],
            [
                Message::Clipboard(clipboard::Message::Delete),
                Message::Clipboard(clipboard::Message::Delete)
            ]
        ),
        "{sent:?}"
    );
}
