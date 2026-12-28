//! The bar's items arriving and leaving, driven frame by frame with made-up instants.

use std::borrow::Cow;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use deskshell::bar::anim::{CHIP, PILL_PAD, SPACING};
use deskshell::bar::{self, Bars, Highlight, Hover, Message, Pill, Surface, tray};
use deskshell_apps::Index;
use deskshell_hypr::{Address, State, Window, Workspace, WorkspaceRef};
use deskshell_media::{PlaybackStatus, Player, Players, mpris};
use deskshell_system::install::{self, Job, Phase};
use deskshell_tray::{Category, Icon, Item, Pixmap, Status, Tooltip};
use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{self, ENTER, EXIT, SHORT};
use deskshell_ui::presence::HOLD;
use deskshell_ui::{Theme, fonts};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{clipboard, mouse};
use iced::futures::executor::block_on;
use iced::window::{self, RedrawRequest};
use iced::{Color, Event, Pixels, Point, Rectangle, Size, Vector};
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const BAR: Size = Size::new(2400.0, 48.0);
const MARGIN: f32 = bar::widgets::GROUP_MARGIN;
const BACK: Color = Color::from_rgb8(0x3a, 0x4a, 0x6b);

fn load_fonts() {
    static FONTS: Once = Once::new();
    FONTS.call_once(|| {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
    });
}

fn workspace_ref(id: i64) -> WorkspaceRef {
    WorkspaceRef { id: Some(id), name: id.to_string(), ..WorkspaceRef::default() }
}

fn window(address: u64, x: i32) -> Window {
    Window {
        address: Address(address),
        at: [x, 40],
        size: [600, 600],
        workspace: workspace_ref(2),
        class: String::from("foot"),
        title: String::from("shell"),
        ..Window::default()
    }
}

fn state() -> State {
    State {
        connected: true,
        monitors: vec![deskshell_hypr::Monitor {
            name: String::from("TEST-1"),
            width: 2400,
            height: 1440,
            scale: 1.0,
            focused: true,
            active_workspace: Some(workspace_ref(2)),
            ..deskshell_hypr::Monitor::default()
        }],
        workspaces: [1, 2, 5]
            .into_iter()
            .map(|id| Workspace { id: Some(id), name: id.to_string(), ..Workspace::default() })
            .collect(),
        windows: vec![window(0xa1, 0), window(0xa2, 700)],
        active_workspace: Some(2),
        focused_monitor: Some(String::from("TEST-1")),
        active_window: Some(Address(0xa1)),
        keyboard_layout: String::from("English (US)"),
    }
}

fn tray_item(key: &str) -> Arc<Item> {
    Arc::new(Item {
        key: key.to_owned(),
        id: key.to_owned(),
        title: String::new(),
        status: Status::Active,
        category: Category::ApplicationStatus,
        icon: Icon::Pixmaps(Arc::from(vec![Pixmap {
            width: 20,
            height: 20,
            rgba: Arc::from([0xd9, 0x8b, 0x3d, 0xff].repeat(400)),
        }])),
        attention: Icon::None,
        overlay: Icon::None,
        tooltip: Tooltip::default(),
        item_is_menu: false,
        menu: None,
    })
}

fn players(playing: bool) -> Players {
    if !playing {
        return Players::default();
    }
    let player = Player {
        bus_name: String::from("org.mpris.MediaPlayer2.test"),
        identity: String::from("Test"),
        desktop_entry: String::new(),
        status: PlaybackStatus::Playing,
        track: mpris::Track::default(),
        can: mpris::Caps::default(),
        position: mpris::Position::default(),
    };
    Players { list: vec![player], active: Some(0), playing_count: 1 }
}

fn updating(active: bool) -> deskshell::updates::View {
    let mut view = deskshell::updates::View::default();
    if active {
        let state = install::State {
            run_id: String::from("1"),
            unit_active: true,
            job: Job {
                id: Some(String::from("1")),
                phase: Some(Phase::Running),
                step: String::from("install"),
                done: Some(5),
                total: Some(12),
                ..Job::default()
            },
            ..install::State::default()
        };
        view.write(&state, true);
    }
    view
}

fn users(list: &[&str]) -> Vec<String> {
    list.iter()
        .map(|name| (*name).to_owned())
        .collect()
}

/// The bounds of the two outer groups, whose sizes are the sums of their items.
#[derive(Default)]
struct Extents {
    left: f32,
    right: f32,
}

impl Operation for Extents {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, _id: Option<&Id>, bounds: Rectangle) {
        if bounds.x == MARGIN {
            self.left = self.left.max(bounds.width);
        }
        if (bounds.x + bounds.width - (BAR.width - MARGIN)).abs() < 0.01 {
            self.right = self.right.max(bounds.width);
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Reports {
    max_width: usize,
    media: usize,
    updates: usize,
}

#[derive(Debug)]
struct Step {
    redraw: RedrawRequest,
    left: f32,
    right: f32,
    reports: usize,
}

struct Rig {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    theme: Theme,
    state: State,
    bars: Bars,
    surface: Surface,
    reports: Reports,
    cursor: mouse::Cursor,
    size: Size,
    now: Instant,
    hovers: Vec<(Hover, bool, Rectangle)>,
    moves: Vec<(Instant, Hover, f32)>,
    presses: Vec<Message>,
}

impl Rig {
    fn new() -> Self {
        load_fonts();
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        let mut bars = Bars::default();
        let state = state();
        bars.hypr
            .sync(&state, &Index::default());
        bars.set_time(
            &"2026-11-13T09:41:00+07:00[Asia/Bangkok]"
                .parse()
                .unwrap(),
        );
        let surface = Surface::new(
            window::Id::unique(),
            1,
            Some(String::from("TEST-1")),
            48,
        );
        Self {
            renderer,
            cache: user_interface::Cache::new(),
            theme: Theme::default(),
            state,
            bars,
            surface,
            reports: Reports::default(),
            cursor: mouse::Cursor::Unavailable,
            size: BAR,
            now: Instant::now(),
            hovers: Vec::new(),
            moves: Vec::new(),
            presses: Vec::new(),
        }
    }

    /// A bar that has started and rests.
    fn ready(now: Instant) -> Self {
        let mut rig = Self::new();
        rig.sync(now);
        rig.play(now);
        assert!(!rig.surface.anim.still());
        rig.reports = Reports::default();
        rig
    }

    fn sync(&mut self, now: Instant) {
        self.now = now;
        self.bars
            .hypr
            .sync(&self.state, &Index::default());
        self.bars.measure(&self.theme);
        let place = self.bars.osd_place();
        self.surface
            .sync_anim(&self.bars, &place, now);
    }

    /// One frame, with its messages handled as the shell handles them.
    fn event(&mut self, event: &Event) -> Step {
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            self.now = *now;
        }
        let now = self.now;
        let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
        let mut ui = clock::at(now, || {
            UserInterface::build(
                bar::view(
                    &self.bars,
                    &self.surface,
                    &self.theme,
                    Highlight::default(),
                ),
                self.size,
                cache,
                &mut self.renderer,
            )
        });
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            std::slice::from_ref(event),
            self.cursor,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, .. } = state else {
            panic!("outdated");
        };
        let mut extents = Extents::default();
        ui.operate(&self.renderer, &mut extents);
        ui.draw(
            &mut self.renderer,
            &iced::Theme::Dark,
            &renderer::Style { text_color: Color::WHITE },
            self.cursor,
        );
        self.cache = ui.into_cache();
        let mut reports = 0;
        for message in messages {
            match message {
                Message::MaxWidth(width) => {
                    reports += 1;
                    self.reports.max_width += 1;
                    if self.surface.set_max_width(width) {
                        self.sync(now);
                    }
                }
                Message::PillInset(pill, inset) => {
                    reports += 1;
                    match pill {
                        Pill::Media => self.reports.media += 1,
                        Pill::Updates => self.reports.updates += 1,
                    }
                    self.surface
                        .pill_insets
                        .set(pill, inset);
                }
                Message::Hover(target, entered, bounds) => {
                    self.hovers
                        .push((target, entered, bounds));
                    self.surface.hovered = entered.then_some(target);
                    let _ = self
                        .bars
                        .hover(self.surface.id, target, entered, bounds);
                }
                Message::TipPlace(target, x) => {
                    self.moves.push((now, target, x));
                    assert!(
                        self.bars
                            .move_tip(self.surface.id, target, x)
                    );
                }
                other => self.presses.push(other),
            }
        }
        Step { redraw: redraw_request, left: extents.left, right: extents.right, reports }
    }

    fn frame(&mut self, now: Instant) -> Step {
        if self.surface.anim.moving() {
            self.surface.settle_anim(now);
        }
        self.event(&Event::Window(window::Event::RedrawRequested(
            now,
        )))
    }

    /// Draws at 240 Hz until nothing asks for a frame, and returns the frames with their times.
    fn play(&mut self, start: Instant) -> Vec<(Duration, Step)> {
        let mut steps = Vec::new();
        let mut now = start;
        loop {
            let step = self.frame(now);
            let done = step.redraw == RedrawRequest::Wait && !self.surface.anim.moving();
            steps.push((now - start, step));
            if done {
                return steps;
            }
            assert!(steps.len() < 400, "never rests");
            now += FRAME;
        }
    }

    fn pixels(&mut self) -> image::RgbaImage {
        let (width, height) = (BAR.width as u32, BAR.height as u32);
        let rgba = self
            .renderer
            .screenshot(Size::new(width, height), 1.0, BACK);
        image::RgbaImage::from_raw(width, height, rgba).expect("a full image")
    }

    fn deadline(&self) -> Option<Instant> {
        self.bars
            .next_exit()
            .into_iter()
            .chain(self.surface.anim.next_exit())
            .min()
    }

    fn expire(&mut self, now: Instant) -> bool {
        self.bars.expire(now) | self.surface.anim.expire(now)
    }
}

/// One item that comes and goes.
struct Case {
    name: &'static str,
    left: bool,
    /// How many boxes and gaps move, each a whole number of pixels wide.
    parts: f32,
    set: fn(&mut Rig, bool, Instant),
}

fn cases() -> [Case; 9] {
    let case = |name, left, parts, set| Case { name, left, parts, set };
    [
        case(
            "the first tray icon and its rule",
            true,
            3.0,
            |rig, on, now| {
                let items = [tray_item("a")];
                rig.bars
                    .tray
                    .sync(if on { &items } else { &[] }, now);
            },
        ),
        case("a workspace dot", true, 1.0, |rig, on, now| {
            let known = rig
                .state
                .workspaces
                .iter()
                .position(|workspace| workspace.id == Some(4));
            match known {
                None if on => rig.state.workspaces.push(Workspace {
                    id: Some(4),
                    name: String::from("4"),
                    ..Workspace::default()
                }),
                Some(at) if !on => {
                    rig.state.workspaces.remove(at);
                }
                _ => {}
            }
            rig.sync(now);
        }),
        case(
            "the media pill and its rule",
            false,
            4.0,
            |rig, on, now| {
                rig.bars
                    .media
                    .sync_players(&players(on), now);
            },
        ),
        case("the update pill", false, 2.0, |rig, on, now| {
            rig.bars
                .update
                .set_at(&updating(on), now);
        }),
        case("the mic dot", false, 2.0, |rig, on, now| {
            let mic = if on { users(&["Recorder"]) } else { Vec::new() };
            rig.bars
                .in_use
                .set(mic, Vec::new(), now);
        }),
        case(
            "the camera dot beside the mic dot",
            false,
            2.0,
            |rig, on, now| {
                let camera = if on { users(&["Browser"]) } else { Vec::new() };
                rig.bars
                    .in_use
                    .set(users(&["Recorder"]), camera, now);
            },
        ),
        case("the keep awake icon", false, 2.0, |rig, on, _| {
            rig.bars.keep_awake = on
        }),
        case("the bell count", false, 3.0, |rig, on, _| {
            rig.bars
                .status
                .sync_notify(false, if on { 12 } else { 0 });
        }),
        case("the paused bell", false, 2.0, |rig, on, _| {
            rig.bars.status.sync_notify(on, 0);
        }),
    ]
}

impl Case {
    fn width(&self, step: &Step) -> f32 {
        if self.left { step.left } else { step.right }
    }

    /// The width at rest, laid out by a bar that never moved.
    fn rest(&self, on: bool) -> f32 {
        let now = Instant::now();
        let mut rig = Rig::new();
        (self.set)(&mut rig, false, now);
        (self.set)(&mut rig, on, now);
        rig.expire(now + HOLD * 8);
        rig.sync(now);
        self.width(&rig.frame(now))
    }

    fn ready(&self, on: bool, now: Instant) -> Rig {
        let mut rig = Rig::ready(now);
        (self.set)(&mut rig, on, now);
        rig.play(now + SHORT);
        rig.expire(now + Duration::from_secs(5));
        rig.play(now + Duration::from_secs(5));
        rig.reports = Reports::default();
        rig
    }
}

fn out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.min(1.0)).powi(3)
}

fn ratio(at: Duration, length: Duration) -> f32 {
    at.as_secs_f32() / length.as_secs_f32()
}

#[test]
fn each_item_opens_over_enter_and_closes_over_exit() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases() {
        let name = case.name;
        let (closed, open) = (case.rest(false), case.rest(true));
        let start = Instant::now();
        let mut rig = case.ready(false, start);
        let wide = open - closed;
        assert!(wide > 6.0, "{name}: {closed} to {open}");

        let start = start + Duration::from_secs(10);
        (case.set)(&mut rig, true, start);
        let steps = rig.play(start);
        assert_eq!(
            case.width(&steps[0].1),
            closed,
            "{name}: it starts from nothing"
        );
        let mut last = closed;
        for (at, step) in &steps {
            let width = case.width(step);
            let curve = closed + wide * out_cubic(ratio(*at, ENTER));
            assert!(
                (width - curve).abs() < 1.0 + case.parts,
                "{name}: {width} at {at:?}, not {curve}"
            );
            assert!(width >= last, "{name}: it goes back at {at:?}");
            last = width;
        }
        assert_eq!(
            last, open,
            "{name}: it ends exactly where it rests"
        );
        let (end, _) = steps.last().unwrap();
        assert!(
            *end >= ENTER && *end <= ENTER + 5 * FRAME,
            "{name}: {end:?}"
        );

        let start = start + Duration::from_secs(10);
        (case.set)(&mut rig, false, start);
        let steps = rig.play(start);
        assert_eq!(case.width(&steps[0].1), open, "{name}");
        for (at, step) in &steps {
            let width = case.width(step);
            let gone = ratio(*at, EXIT).min(1.0).powi(3);
            let curve = open - wide * gone;
            assert!(
                (width - curve).abs() < 1.0 + case.parts,
                "{name}: {width} at {at:?}, not {curve}"
            );
        }
        let (end, step) = steps.last().unwrap();
        assert_eq!(case.width(step), closed, "{name}");
        // The bell also eases its colour.
        assert!(
            *end >= EXIT && *end <= SHORT + 5 * FRAME,
            "{name}: {end:?}"
        );
        if let Some(due) = rig.deadline() {
            assert!(due > start + *end - 5 * FRAME && due <= start + HOLD);
            assert!(rig.expire(due), "{name}: the deadline drops it");
            assert_eq!(rig.deadline(), None);
            let step = rig.frame(due);
            assert_eq!(
                (case.width(&step), step.redraw),
                (closed, RedrawRequest::Wait),
                "{name}: the drop moves nothing"
            );
        }
    }
}

#[test]
fn a_whole_transition_reports_once_and_at_rest() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases() {
        let start = Instant::now();
        let mut rig = Rig::ready(start);
        (case.set)(&mut rig, false, start);
        rig.bars
            .media
            .sync_players(&players(true), start);
        rig.bars
            .update
            .set_at(&updating(true), start);
        rig.play(start + SHORT);
        rig.expire(start + Duration::from_secs(5));
        rig.play(start + Duration::from_secs(5));
        for (round, on) in [(1, true), (2, false)] {
            let off = round == 1 && case.name.contains("pill");
            if off {
                continue;
            }
            rig.reports = Reports::default();
            let before = rig.surface.pill_insets;
            let start = start + round * Duration::from_secs(10);
            (case.set)(&mut rig, on, start);
            let steps = rig.play(start);
            let moving = if on { ENTER } else { EXIT };
            for (at, step) in &steps {
                assert!(
                    step.reports == 0 || *at >= moving,
                    "{}: a report at {at:?}",
                    case.name
                );
            }
            let Reports { max_width, media, updates } = rig.reports;
            assert!(
                max_width <= 1 && media <= 1 && updates <= 1,
                "{}: {:?} in {} frames",
                case.name,
                rig.reports,
                steps.len()
            );
            assert!(
                steps.len() > 25,
                "{}: it moved over many frames",
                case.name
            );
            if case.left {
                assert_eq!(
                    rig.surface.pill_insets, before,
                    "{}: the right group kept its place",
                    case.name
                );
            }

            let mut still = Rig::new();
            still
                .bars
                .media
                .sync_players(&players(true), start);
            still
                .bars
                .update
                .set_at(&updating(true), start);
            (case.set)(&mut still, on, start);
            still.sync(start);
            still.frame(start);
            for pill in [Pill::Media, Pill::Updates] {
                if still.bars.shows(pill) {
                    assert_eq!(
                        rig.surface.pill_insets.get(pill),
                        still.surface.pill_insets.get(pill),
                        "{}: {pill:?} ends at its place at rest",
                        case.name
                    );
                }
            }
            assert_eq!(
                rig.surface.max_width, still.surface.max_width,
                "{}",
                case.name
            );
        }
    }
}

#[test]
fn an_item_that_comes_back_grows_from_where_it_is() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases() {
        let name = case.name;
        let start = Instant::now();
        let mut rig = case.ready(true, start);
        let start = start + Duration::from_secs(10);
        let open = case.width(&rig.frame(start));
        (case.set)(&mut rig, false, start);
        rig.frame(start);
        let turn = start + EXIT * 9 / 10;
        let cut = case.width(&rig.frame(turn));
        assert!(cut < open, "{name}: {cut} of {open}");
        (case.set)(&mut rig, true, turn);
        assert_eq!(rig.deadline(), None, "{name}: its exit is off");
        let steps = rig.play(turn);
        assert_eq!(
            case.width(&steps[0].1),
            cut,
            "{name}: it turns where it is"
        );
        assert_eq!(
            case.width(&steps.last().unwrap().1),
            open,
            "{name}"
        );
        assert!(
            steps
                .windows(2)
                .all(|pair| case.width(&pair[0].1) <= case.width(&pair[1].1)),
            "{name}"
        );
    }
}

#[test]
fn a_leave_without_frames_ends_at_its_deadline() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases() {
        let name = case.name;
        let start = Instant::now();
        let mut rig = case.ready(true, start);
        let start = start + Duration::from_secs(10);
        (case.set)(&mut rig, false, start);
        if let Some(due) = rig.deadline() {
            assert_eq!(due, start + HOLD, "{name}");
            assert!(!rig.expire(due - MS), "{name}");
            assert!(rig.expire(due), "{name}");
        }
        rig.sync(start + HOLD);
        let steps = rig.play(start + HOLD);
        assert_eq!(
            case.width(&steps.last().unwrap().1),
            case.rest(false),
            "{name}"
        );
    }
}

#[test]
fn an_exit_at_a_low_scale_ends_before_its_deadline() {
    const SLOW_FRAME: Duration = Duration::from_micros(16_667);
    for scale in [0.05, 0.18, 0.5] {
        let _motion = motion::isolate(motion::State { scale, on: true });
        for case in cases() {
            let name = case.name;
            let start = Instant::now();
            let mut rig = case.ready(true, start);
            let start = start + Duration::from_secs(10);
            (case.set)(&mut rig, false, start);
            let Some(due) = rig.deadline() else {
                continue;
            };
            let closed = case.rest(false);
            let mut now = start;
            let end = loop {
                now += SLOW_FRAME;
                if case.width(&rig.frame(now)) == closed {
                    break now;
                }
            };
            assert!(
                end <= due,
                "{name} at {scale}: closed at {:?}, dropped at {:?}",
                end - start,
                due - start
            );
        }
    }
}

fn cover(rig: &mut Rig, on: bool, now: Instant) {
    rig.state.windows[0].fullscreen = if on { 2 } else { 0 };
    for workspace in &mut rig.state.workspaces {
        workspace.has_fullscreen = on && workspace.id == Some(2);
    }
    rig.sync(now);
}

#[test]
fn a_covered_bar_jumps_and_nothing_plays_when_the_cover_ends() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases() {
        let name = case.name;
        let start = Instant::now();
        let mut rig = case.ready(false, start);
        cover(&mut rig, true, start);
        assert!(rig.surface.anim.still());
        rig.play(start);
        let (closed, open) = (case.rest(false), case.rest(true));
        for (on, rest) in [(true, open), (false, closed), (true, open)] {
            (case.set)(&mut rig, on, start);
            let step = rig.event(&Event::Mouse(mouse::Event::CursorLeft));
            assert_eq!(
                case.width(&step),
                rest,
                "{name}: at once, with no frame"
            );
        }
        let start = start + Duration::from_secs(2);
        cover(&mut rig, false, start);
        for (at, step) in rig.play(start) {
            assert_eq!(case.width(&step), open, "{name}: still at {at:?}");
        }

        (case.set)(&mut rig, false, start);
        rig.frame(start);
        rig.frame(start + EXIT / 2);
        cover(&mut rig, true, start + EXIT / 2);
        let step = rig.event(&Event::Mouse(mouse::Event::CursorLeft));
        assert_eq!(
            case.width(&step),
            closed,
            "{name}: a cover ends the exit"
        );
    }
}

const FOCUSED: bar::anim::ChipKey = bar::anim::ChipKey { address: 0xa1, float: false };

/// A narrow bar at rest with a long title, that an update made narrower under a cover.
fn cut_under_a_cover(start: Instant) -> (Rig, f32) {
    let mut rig = Rig::new();
    rig.size.width = 1000.0;
    rig.state.windows[0].title = "word ".repeat(40);
    rig.sync(start);
    rig.play(start);
    let wide = rig.surface.anim.chip(FOCUSED).unwrap();
    cover(&mut rig, true, start);
    rig.play(start);
    rig.bars
        .update
        .set_at(&updating(true), start);
    rig.event(&Event::Mouse(mouse::Event::CursorLeft));
    (rig, wide)
}

#[test]
fn a_title_cut_shorter_under_a_cover_does_not_ease_when_the_cover_ends() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for frame in [FRAME, 120 * MS] {
        let start = Instant::now();
        let (mut rig, wide) = cut_under_a_cover(start);
        let start = start + Duration::from_secs(2);
        cover(&mut rig, false, start);
        let mut seen = Vec::new();
        for at in 1..60 {
            rig.frame(start + at * frame);
            seen.push(rig.surface.anim.chip(FOCUSED).unwrap());
        }
        let cut = *seen.last().unwrap();
        assert!(cut < wide - 40.0, "{wide} to {cut}");
        assert!(
            seen.iter()
                .all(|&width| width == wide || width == cut),
            "{frame:?}: {seen:?}"
        );
        assert_eq!(rig.reports.max_width, 2, "one for the start");

        let start = start + Duration::from_secs(60);
        rig.bars
            .update
            .set_at(&updating(false), start);
        let steps = rig.play(start);
        assert_eq!(rig.surface.anim.chip(FOCUSED), Some(wide));
        let (end, _) = steps.last().unwrap();
        assert!(
            *end > EXIT + SHORT / 2,
            "{end:?}: without a cover it eases"
        );
    }
}

#[test]
fn a_title_cut_shorter_under_a_cover_does_not_ease_beside_moving_dots() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let (mut rig, _) = cut_under_a_cover(start);
    let long = 0xb1;
    rig.state.windows.push(Window {
        workspace: workspace_ref(5),
        title: "word ".repeat(40),
        ..window(long, 0)
    });
    let start = start + Duration::from_secs(2);
    rig.state.monitors[0].active_workspace = Some(workspace_ref(5));
    rig.state.active_workspace = Some(5);
    rig.state.active_window = Some(Address(long));
    rig.sync(start);
    let chip = |rig: &Rig| {
        rig.surface
            .anim
            .chip(bar::anim::ChipKey { address: long, float: false })
            .unwrap()
    };
    let wide = chip(&rig);
    let steps: Vec<_> = (0..60)
        .map(|at| {
            rig.frame(start + at * FRAME);
            (chip(&rig), rig.surface.anim.dot(5, true))
        })
        .collect();
    let (cut, _) = steps[59];
    assert!(cut < wide - 40.0, "{wide} to {cut}");
    assert!(
        steps
            .iter()
            .all(|&(width, _)| width == wide || width == cut),
        "{steps:?}"
    );
    assert!(
        steps
            .iter()
            .filter(|(_, dot)| *dot > bar::anim::DOT && *dot < bar::anim::DOT_FOCUSED)
            .count()
            > 20,
        "the dot still eases: {steps:?}"
    );
}

/// The bar is rebuilt, but the compositor asks for no frame, as under the lock.
fn rebuild(rig: &mut Rig, now: Instant) {
    rig.now = now;
    rig.event(&Event::Mouse(mouse::Event::CursorLeft));
}

#[test]
fn what_changed_while_no_frame_came_is_there_in_the_first_one() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases() {
        let name = case.name;
        let start = Instant::now();
        let mut rig = case.ready(false, start);
        let mut now = start + Duration::from_secs(10);
        for on in [true, false] {
            (case.set)(&mut rig, on, now);
            rebuild(&mut rig, now);
            assert!(!rig.surface.anim.still());
            now += Duration::from_secs(10);
            if let Some(due) = rig.deadline() {
                rig.expire(due);
            }
            rig.surface.settle_anim(now);
            let step = rig.frame(now);
            assert_eq!(case.width(&step), case.rest(on), "{name}: {on}");
            let first = rig.pixels();
            rig.play(now);
            assert!(
                first == rig.pixels(),
                "{name}: {on}: a colour or the ring still moves"
            );
        }
    }
}

#[test]
fn a_width_that_changes_after_a_cover_eases() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut rig = Rig::new();
    rig.size.width = 1000.0;
    rig.state.windows[0].title = "word ".repeat(40);
    rig.sync(start);
    rig.play(start);
    let wide = rig.surface.anim.chip(FOCUSED).unwrap();
    cover(&mut rig, true, start);
    rig.play(start);
    cover(&mut rig, false, start);
    rig.play(start);

    let start = start + 60 * MS;
    rig.bars
        .update
        .set_at(&updating(true), start);
    let seen: Vec<_> = (0..120)
        .map(|at| {
            rig.frame(start + at * FRAME);
            rig.surface.anim.chip(FOCUSED).unwrap()
        })
        .collect();
    let cut = seen[119];
    assert!(cut < wide - 40.0, "{wide} to {cut}");
    let between = |width: &&f32| **width > cut + 1.0 && **width < wide - 1.0;
    assert!(
        seen.iter().filter(between).count() > 15,
        "{seen:?}"
    );
}

#[test]
fn the_bell_takes_presses_on_its_whole_plate() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    for (count, mic) in [(0, true), (12, true), (0, false)] {
        let mut rig = Rig::ready(start);
        rig.bars
            .status
            .sync_notify(false, count);
        rig.bars
            .status
            .sync_audio(&deskshell_media::Audio {
                source: mic.then(deskshell_media::Device::default),
                ..deskshell_media::Audio::default()
            });
        rig.play(start);
        let mut taken = Vec::new();
        for x in (0..BAR.width as u32).rev().take(400) {
            let x = x as f32 + 0.5;
            rig.cursor = mouse::Cursor::Available(Point::new(x, 24.0));
            rig.presses.clear();
            rig.event(&Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left,
            )));
            match rig.presses[..] {
                [Message::Bell(_)] => taken.push((x, true)),
                [Message::Mic] => taken.push((x, false)),
                _ => {}
            }
        }
        let width = |bell| {
            taken
                .iter()
                .filter(|(_, bells)| *bells == bell)
                .count() as f32
        };
        let area = if mic { 32.0 } else { 0.0 };
        assert_eq!(width(false), area, "the mic's area, mic {mic}");
        if count == 0 {
            assert_eq!(width(true), 26.0);
        } else {
            assert!(width(true) > 34.0, "{taken:?}");
        }
    }
}

#[test]
fn a_press_shows_on_every_spot_that_has_an_action() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut rig = Rig::ready(start);
    rig.bars
        .tray
        .sync(&[tray_item("a")], start);
    rig.play(start);
    let start = start + Duration::from_secs(1);
    let right = rig.frame(start).right;
    let clock = BAR.width - MARGIN - right;
    // Points beside the glyphs, inside the plate of each spot.
    let spots = [
        ("the picture", MARGIN + 4.0 + 16.0, 12.0),
        (
            "a tray icon",
            MARGIN
                + 4.0
                + 32.0
                + 10.0
                + 3.0 * 18.0
                + 14.0
                + 10.0
                + 1.0
                + 10.0
                + tray::ICON_PX as f32 / 2.0,
            13.0,
        ),
        (
            "the mic",
            clock + 4.0 + 12.0 + 3.0 * 30.0 + 9.0,
            12.0,
        ),
        (
            "the empty bell",
            clock + 4.0 + 12.0 + 4.0 * 30.0 + 8.0,
            14.0,
        ),
    ];
    for (name, x, y) in spots {
        let look = |rig: &mut Rig| {
            rig.pixels()
                .get_pixel(x as u32, y as u32)
                .0
        };
        let rest = look(&mut rig);
        rig.cursor = mouse::Cursor::Available(Point::new(x, 24.0));
        rig.event(&Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(x, 24.0),
        }));
        rig.play(start);
        let hovered = look(&mut rig);
        rig.event(&Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        )));
        rig.play(start);
        let pressed = look(&mut rig);
        rig.event(&Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        )));
        rig.play(start + Duration::from_secs(1));
        assert_eq!(look(&mut rig), hovered, "{name}: released");
        rig.cursor = mouse::Cursor::Unavailable;
        rig.event(&Event::Mouse(mouse::Event::CursorLeft));
        rig.play(start + Duration::from_secs(1));
        rig.frame(start + Duration::from_secs(3));
        rig.play(start + Duration::from_secs(4));
        assert_eq!(look(&mut rig), rest, "{name}: it rests again");
        assert!(
            rest != hovered && hovered != pressed,
            "{name}: {rest:?} {hovered:?} {pressed:?}"
        );
    }
}

#[test]
fn a_bar_that_starts_takes_its_place_at_once() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases() {
        let now = Instant::now();
        let mut rig = Rig::new();
        assert!(rig.surface.anim.still());
        rig.event(&Event::Mouse(mouse::Event::CursorLeft));
        (case.set)(&mut rig, true, now);
        let step = rig.frame(now);
        assert_eq!(
            case.width(&step),
            case.rest(true),
            "{}",
            case.name
        );
    }
}

#[test]
fn with_motion_off_an_item_is_there_or_gone_in_one_frame() {
    let _motion = motion::isolate(motion::State { scale: 1.0, on: false });
    for case in cases() {
        let name = case.name;
        let start = Instant::now();
        let mut rig = case.ready(false, start);
        for (on, rest) in [(true, case.rest(true)), (false, case.rest(false))] {
            (case.set)(&mut rig, on, start);
            assert_eq!(rig.deadline(), None, "{name}: nothing is held");
            assert_eq!(case.width(&rig.frame(start)), rest, "{name}");
            let more = rig.play(start + FRAME).len();
            assert_eq!(more, 1, "{name}: one frame for the reports");
        }
    }
}

#[test]
fn a_minute_draws_one_frame() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut rig = Rig::ready(start);
    for minute in ["09:42", "11:11", "20:58"] {
        rig.bars.set_time(
            &format!("2026-11-13T{minute}:00+07:00[Asia/Bangkok]")
                .parse()
                .unwrap(),
        );
        let steps = rig.play(start + Duration::from_secs(60));
        assert_eq!(steps.len(), 1, "{minute}");
        assert_eq!(steps[0].1.reports, 0, "{minute}");
    }
}

/// The widths of the parts until they rest, and that of the pill then. The pill keeps to its
/// parts on every frame.
fn chips(rig: &mut Rig, now: Instant) -> (Vec<(Duration, f32)>, f32) {
    let mut widths = Vec::new();
    let mut at = now;
    loop {
        let step = rig.frame(at);
        let shown = rig
            .surface
            .anim
            .pieces(
                &rig.surface
                    .anim
                    .parts(rig.bars.hypr.monitor("TEST-1")),
            )
            .map(|piece| piece.gap + piece.width)
            .sum::<f32>();
        let pill = rig
            .surface
            .anim
            .pill()
            .unwrap_or_default();
        assert!(
            (pill - shown - 2.0 * PILL_PAD).abs() < 0.01,
            "a pill of {pill} around {shown}"
        );
        widths.push((at - now, shown));
        if step.redraw == RedrawRequest::Wait && !rig.surface.anim.moving() {
            return (widths, pill);
        }
        assert!(widths.len() < 400, "never rests");
        at += FRAME;
    }
}

#[test]
fn a_window_opens_and_closes_its_chip_by_width() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut rig = Rig::ready(start);
    let (rest, pill) = chips(&mut rig, start);
    let rest = rest[0].1;
    let full = CHIP + SPACING;

    let start = start + Duration::from_secs(1);
    rig.state
        .windows
        .push(window(0xa3, 1400));
    rig.sync(start);
    let (widths, opened) = chips(&mut rig, start);
    assert_eq!(widths[0].1, rest, "it starts from nothing");
    for (at, width) in &widths {
        let curve = rest + full * out_cubic(ratio(*at, ENTER));
        assert!(
            (width - curve).abs() < 0.01,
            "{width} at {at:?}, not {curve}"
        );
    }
    assert_eq!(opened, pill + full);

    let start = start + Duration::from_secs(1);
    rig.state.windows.remove(1);
    rig.sync(start);
    let (widths, closed) = chips(&mut rig, start);
    for (at, width) in &widths {
        let curve = rest + full - full * ratio(*at, EXIT).min(1.0).powi(3);
        assert!(
            (width - curve).abs() < 0.01,
            "{width} at {at:?}, not {curve}"
        );
    }
    assert_eq!(closed, pill);
    let due = rig
        .deadline()
        .expect("the closed chip is held");
    assert_eq!(due, start + HOLD);
    assert!(rig.expire(due));
    rig.sync(due);
    let step = rig.frame(due);
    assert_eq!(step.redraw, RedrawRequest::Wait);
    assert_eq!(rig.surface.anim.pill(), Some(pill));
    assert!(!rig.surface.anim.moving());
    assert_eq!(rig.reports, Reports::default());
}

/// A bar with a third window on the right, and the pointer on its chip.
fn pointed(start: Instant) -> Rig {
    let mut rig = Rig::ready(start);
    rig.state
        .windows
        .push(window(0xa3, 1400));
    rig.sync(start);
    rig.play(start);
    for x in 0..BAR.width as u32 {
        rig.cursor = mouse::Cursor::Available(Point::new(x as f32, 24.0));
        rig.event(&Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(x as f32, 24.0),
        }));
        if rig.surface.hovered == Some(Hover::Chip(0xa3)) {
            rig.hovers.clear();
            return rig;
        }
    }
    panic!("no chip under the pointer");
}

#[test]
fn a_part_that_opens_resets_the_chips_behind_it_once() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut rig = pointed(start);
    let start = start + Duration::from_secs(1);
    rig.cursor = match rig.cursor {
        mouse::Cursor::Available(at) => mouse::Cursor::Available(at + Vector::new(20.0, 0.0)),
        other => other,
    };
    rig.state
        .windows
        .insert(1, window(0xa4, 300));
    rig.sync(start);
    rig.play(start);
    let entered = rig
        .hovers
        .iter()
        .filter(|(target, entered, _)| *target == Hover::Chip(0xa3) && *entered)
        .count();
    assert_eq!(entered, 1, "{:?}", rig.hovers);
}

#[test]
fn a_chip_under_the_pointer_says_once_where_it_came_to_rest() {
    // At a slow scale the last steps are too small for an `f32`, so the place repeats.
    for scale in [1.0, 8.0] {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let start = Instant::now();
        let mut rig = pointed(start);
        let mouse::Cursor::Available(at) = rig.cursor else {
            panic!("no pointer");
        };
        rig.cursor = mouse::Cursor::Available(at + Vector::new(20.0, 0.0));
        let start = start + Duration::from_secs(1);
        rig.play(start);
        assert_eq!(rig.moves, []);
        motion::set_scale(scale);
        rig.state
            .windows
            .insert(1, window(0xa4, 300));
        rig.sync(start);
        let (end, _) = rig.play(start).pop().unwrap();
        let [(when, target, rest)] = rig.moves[..] else {
            panic!("{scale}: {:?}", rig.moves);
        };
        assert_eq!(target, Hover::Chip(0xa3));
        assert!(
            when - start >= motion::length(ENTER) && when - start <= end,
            "{scale}: {:?}",
            when - start
        );
        let (_, _, before) = *rig
            .hovers
            .iter()
            .find(|(hovered, entered, _)| *hovered == target && *entered)
            .unwrap();
        let moved = rest - before.center_x();
        assert!(
            (moved - (CHIP + SPACING) / 2.0).abs() < 0.01,
            "the row is centred, so half of the new chip: {moved}"
        );
    }
}

/// A reveal moves in whole pixels, so at 240 Hz what is beside it stands still for frames.
#[test]
fn a_spot_beside_a_reveal_says_once_where_it_came_to_rest() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for case in cases()
        .iter()
        .filter(|case| ["the keep awake icon", "the paused bell"].contains(&case.name))
    {
        let name = case.name;
        let start = Instant::now();
        let mut rig = case.ready(false, start);
        rig.bars
            .in_use
            .set(users(&["Recorder"]), users(&["Recorder"]), start);
        rig.play(start);
        let mut now = start + Duration::from_secs(1);
        for x in 1200..2400 {
            rig.cursor = mouse::Cursor::Available(Point::new(x as f32 + 0.5, 24.0));
            rig.frame(now);
            if rig.surface.hovered == Some(Hover::InUse) {
                break;
            }
        }
        rig.play(now);
        assert_eq!(rig.moves, [], "{name}");
        for (on, length) in [(true, ENTER), (false, EXIT)] {
            now += Duration::from_secs(1);
            (case.set)(&mut rig, on, now);
            rig.play(now);
            let [(when, Hover::InUse, _)] = rig.moves[..] else {
                panic!("{name} {on}: {:?}", rig.moves);
            };
            assert!(
                when - now >= length,
                "{name} {on}: {:?}",
                when - now
            );
            assert_eq!(rig.surface.hovered, Some(Hover::InUse));
            rig.moves.clear();
        }
    }
}

#[test]
fn a_window_that_opens_with_the_focus_stays_inside_its_pill() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut rig = Rig::ready(start);
    let (_, pill) = chips(&mut rig, start);
    let start = start + Duration::from_secs(1);
    rig.state.windows.push(Window {
        class: String::from("a longer class than the others"),
        ..window(0xa3, 1400)
    });
    rig.state.active_window = Some(Address(0xa3));
    rig.sync(start);
    let (_, opened) = chips(&mut rig, start);
    assert!(opened > pill + CHIP);

    let start = start + Duration::from_secs(1);
    rig.state.windows.pop();
    rig.state.active_window = Some(Address(0xa1));
    rig.sync(start);
    let (_, closed) = chips(&mut rig, start);
    assert_eq!(closed, pill);
}

fn out_dir() -> std::path::PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/bar-motion");
    fs::create_dir_all(&dir).expect("output dir");
    dir
}

#[test]
fn the_update_plate_is_opaque_while_it_opens() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let dir = out_dir();
    let start = Instant::now();
    let mut rig = Rig::ready(start);
    let closed = rig.frame(start).right;
    rig.bars
        .update
        .set_at(&updating(true), start);
    rig.frame(start);
    let half = rig.frame(start + ENTER / 4);
    let mid = rig.pixels();
    mid.save(dir.join("update-mid.png"))
        .unwrap();
    rig.play(start + ENTER / 2);
    let open = rig.frame(start + ENTER * 2).right;
    let full = rig.pixels();
    full.save(dir.join("update-open.png"))
        .unwrap();

    // This row crosses the plate above the ring and the text.
    let row = 8;
    let at = |image: &image::RgbaImage, x: f32| image.get_pixel(x as u32, row).0;
    let plate = at(&full, BAR.width - MARGIN - closed - 8.0 - 40.0);
    let back = BACK.into_rgba8();
    assert_ne!(plate, back);
    let count = |image: &image::RgbaImage, wide: f32| {
        let end = BAR.width - MARGIN - closed;
        ((end - wide) as u32..end as u32)
            .filter(|&x| image.get_pixel(x, row).0 == plate)
            .count() as f32
    };
    let shown = half.right - closed;
    // The round corners and the gap to the next pill are no part of the flat plate.
    let gap = 8.0;
    let corners = open - closed - gap - count(&full, open - closed);
    assert!(corners < 24.0, "{corners}");
    let flat = shown - gap * out_cubic(0.25) - corners;
    let mid_plate = count(&mid, shown);
    assert!(
        (flat - mid_plate).abs() <= 2.0,
        "{mid_plate} px of the full plate, not {flat}"
    );
}

#[test]
fn dot_and_chip_colors_ease_over_short() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut rig = Rig::ready(start);
    // Workspace 1 is the first dot, after the picture and a gap.
    let center = Point::new(
        MARGIN + 4.0 + 32.0 + 10.0 + 5.0 + 4.0,
        BAR.height / 2.0,
    );
    let color = |rig: &mut Rig| {
        rig.pixels()
            .get_pixel(center.x as u32, center.y as u32)
            .0
    };
    rig.frame(start);
    let rest = color(&mut rig);
    let colors = rig.theme.colors;
    rig.state.windows[1].workspace = workspace_ref(1);
    rig.sync(start);
    rig.play(start);
    let start = start + Duration::from_secs(1);
    assert!(
        rig.bars
            .hypr
            .urgent(Address(0xa2), &rig.state)
    );
    rig.frame(start);
    assert_eq!(color(&mut rig), rest);
    let steps = rig.play(start);
    let (end, _) = steps.last().unwrap();
    assert!(
        *end >= SHORT && *end < SHORT + 2 * FRAME,
        "{end:?}"
    );
    assert_eq!(
        color(&mut rig)[..3],
        colors.danger.into_rgba8()[..3]
    );

    let start = start + Duration::from_secs(1);
    let mut rig = Rig::ready(start);
    rig.bars
        .hypr
        .urgent(Address(0xa2), &rig.state);
    let key = |address| bar::anim::ChipKey { address, float: false };
    rig.state.active_window = Some(Address(0xa2));
    rig.sync(start);
    rig.surface
        .settle_anim(start + SHORT / 4);
    let focus = |rig: &Rig, address| {
        rig.surface
            .anim
            .chip_focus(key(address))
            .unwrap()
    };
    assert!((focus(&rig, 0xa2) - 0.25).abs() < 1e-3);
    assert!((focus(&rig, 0xa1) - 0.75).abs() < 1e-3);
    rig.surface.settle_anim(start + SHORT);
    assert_eq!((focus(&rig, 0xa1), focus(&rig, 0xa2)), (0.0, 1.0));
}
