//! The Hub's motions, driven frame by frame with made-up instants.

mod hub_common;

use std::borrow::Cow;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use deskshell::aur::desk::Desk;
use deskshell::notification::Message as EntryMessage;
use deskshell::panel;
use deskshell::panel::hub::{
    CONTENT, ConnectionsMessage as Conn, ControlsMessage as Ctl, Hub, Message,
    NotificationsMessage as Note, Secret, Sources, Tab,
};
use deskshell::updates::View;
use deskshell_net::{Adapter, BtState, ConnState, FailReason, NetError, NetErrorReason};
use deskshell_notify::Entry;
use deskshell_system::{Isolation, PowerMode};
use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{self, ENTER, EXIT, QUICK, SHORT, State};
use deskshell_ui::presence::HOLD;
use deskshell_ui::{Theme, fonts};
use hub_common::{entry, full, now, wifi};
use iced::advanced::graphics::text::{Text, font_system};
use iced::advanced::renderer::{self, Headless};
use iced::advanced::text::Paragraph as _;
use iced::advanced::widget::operation::{Outcome, Scrollable};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{InputMethod, clipboard, mouse};
use iced::futures::executor::block_on;
use iced::futures::{FutureExt as _, StreamExt as _};
use iced::keyboard::{self, Key};
use iced::window::{self, RedrawRequest};
use iced::{Background, Color, Event, Pixels, Point, Rectangle, Size, Task, Vector};
use iced_test::runtime::Action;
use iced_test::runtime::task::into_stream;
use iced_test::runtime::user_interface::{self, UserInterface};
use image::RgbaImage;

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const BACK: Color = Color::from_rgb8(0x3a, 0x4a, 0x6b);
/// The knob lands `SHORT` after it has its size, which takes another `SHORT`.
const KNOB: Duration = Duration::from_millis(280);

fn load_fonts() {
    static FONTS: Once = Once::new();
    FONTS.call_once(|| {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
    });
}

/// What a view holds that can be found: its texts, and the heights of what its lists scroll.
#[derive(Default)]
struct Found {
    texts: Vec<(String, Rectangle)>,
    lists: Vec<f32>,
    in_list: bool,
}

impl Operation for Found {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, _id: Option<&Id>, bounds: Rectangle) {
        if std::mem::take(&mut self.in_list) {
            self.lists.push(bounds.height);
        }
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.texts
            .push((text.to_owned(), bounds));
    }

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        _bounds: Rectangle,
        _content: Rectangle,
        _translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        self.in_list = true;
    }
}

impl Found {
    fn text(&self, wanted: &str) -> Option<Rectangle> {
        self.texts
            .iter()
            .find(|(text, _)| text == wanted)
            .map(|(_, bounds)| *bounds)
    }

    /// The height of what the network list scrolls.
    fn networks(&self) -> f32 {
        self.lists[1]
    }
}

#[derive(Debug, Default, PartialEq)]
struct Drawn {
    texts: Vec<(String, Rectangle)>,
    plates: Vec<(Rectangle, Background)>,
}

impl Drawn {
    /// The one text that starts with `wanted` in `bounds`.
    fn text(&self, wanted: &str, bounds: Rectangle) -> Option<Rectangle> {
        let mut found = self
            .texts
            .iter()
            .filter(|(text, place)| text.starts_with(wanted) && bounds.contains(place.center()))
            .map(|(_, place)| *place);
        let one = found.next();
        assert_eq!(found.next(), None, "{wanted} twice");
        one
    }

    /// The smallest plate around `point` that is as wide as a card or a row.
    fn card(&self, point: Point) -> Rectangle {
        self.plates
            .iter()
            .map(|(bounds, _)| *bounds)
            .filter(|bounds| bounds.contains(point) && (420.0..450.0).contains(&bounds.width))
            .min_by(|a, b| a.height.total_cmp(&b.height))
            .expect("a card")
    }
}

struct Rig {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    theme: Theme,
    panel: panel::Sources,
    sources: Sources,
    install: Option<View>,
    all: Vec<Arc<Entry>>,
    hub: Hub,
    cursor: mouse::Cursor,
    now: Instant,
    messages: Vec<Message>,
}

impl Rig {
    fn new(sources: Sources) -> Self {
        load_fonts();
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        let mut rig = Self {
            renderer,
            cache: user_interface::Cache::new(),
            theme: Theme::default(),
            panel: panel::Sources::default(),
            all: sources.notify.history.clone(),
            sources,
            install: None,
            hub: Hub::default(),
            cursor: mouse::Cursor::Unavailable,
            now: Instant::now(),
            messages: Vec::new(),
        };
        rig.open();
        rig.play(rig.now);
        rig
    }

    fn open(&mut self) {
        let env = self.panel.env(&self.theme);
        let _ = self
            .hub
            .open(&env, self.sources.inputs(), &now());
    }

    fn refresh(&mut self) {
        let _ = self.refresh_task();
    }

    fn refresh_task(&mut self) -> Task<Message> {
        self.hub.refresh(
            &self.theme,
            &self.panel.apps,
            self.sources.inputs(),
            &now(),
        )
    }

    fn send(&mut self, message: Message) {
        let _ = self.send_task(message);
    }

    fn send_task(&mut self, message: Message) -> Task<Message> {
        let env = self.panel.env(&self.theme);
        let task = self.hub.update(
            message,
            &env,
            self.sources.inputs(),
            &mut Vec::new(),
        );
        self.hub.drain_effects();
        task
    }

    /// Runs the operations of a task on a new view, before any frame, as the shell does. The
    /// timers in it need a tokio runtime.
    fn operate(&mut self, task: Task<Message>) {
        let Some(mut stream) = into_stream(task) else {
            return;
        };
        while let Some(Some(action)) = stream.next().now_or_never() {
            let Action::Widget(mut operation) = action else {
                continue;
            };
            self.with_ui(|ui, renderer| {
                loop {
                    ui.operate(renderer, operation.as_mut());
                    match operation.finish() {
                        Outcome::Chain(next) => operation = next,
                        Outcome::None | Outcome::Some(()) => break,
                    }
                }
            });
        }
    }

    /// Changes something `after` the last frame.
    fn change(&mut self, after: Duration, change: impl FnOnce(&mut Self)) -> Instant {
        self.now += after;
        clock::at(self.now, || change(self));
        self.now
    }

    fn with_ui<T>(
        &mut self,
        run: impl FnOnce(
            &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
            &mut iced::Renderer,
        ) -> T,
    ) -> T {
        let mut env = self.panel.env(&self.theme);
        env.updates = self.install.as_ref();
        let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
        let mut ui = clock::at(self.now, || {
            UserInterface::build(
                self.hub
                    .view(&env, self.sources.inputs()),
                self.theme.frame_size(CONTENT),
                cache,
                &mut self.renderer,
            )
        });
        let out = run(&mut ui, &mut self.renderer);
        self.cache = ui.into_cache();
        out
    }

    /// A new view after a message or a change, with no frame.
    fn rebuild(&mut self) {
        self.with_ui(|_, _| ());
    }

    fn events(&mut self, events: &[Event]) -> RedrawRequest {
        let cursor = self.cursor;
        let mut messages = Vec::new();
        let redraw = self.with_ui(|ui, renderer| {
            let (state, _) = ui.update(
                events,
                cursor,
                renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            match state {
                user_interface::State::Updated { redraw_request, .. } => redraw_request,
                user_interface::State::Outdated => panic!("outdated"),
            }
        });
        self.messages.append(&mut messages);
        redraw
    }

    /// The pointer's look, as the shell asks for it after an event.
    fn pointer(&mut self) -> mouse::Interaction {
        let cursor = self.cursor;
        self.with_ui(|ui, renderer| {
            let (state, _) = ui.update(
                &[],
                cursor,
                renderer,
                &mut clipboard::Null,
                &mut Vec::new(),
            );
            match state {
                user_interface::State::Updated { mouse_interaction, .. } => mouse_interaction,
                user_interface::State::Outdated => panic!("outdated"),
            }
        })
    }

    /// Whether something in the view takes the event for itself.
    fn takes(&mut self, event: &Event) -> bool {
        let cursor = self.cursor;
        let mut messages = Vec::new();
        let status = self.with_ui(|ui, renderer| {
            ui.update(
                std::slice::from_ref(event),
                cursor,
                renderer,
                &mut clipboard::Null,
                &mut messages,
            )
            .1[0]
        });
        self.messages.append(&mut messages);
        status == iced::event::Status::Captured
    }

    /// Whether something in the view takes text on the next frame.
    fn takes_text(&mut self) -> bool {
        self.caret(self.now + FRAME).is_some()
    }

    /// The caret of what takes text in a frame.
    fn caret(&mut self, now: Instant) -> Option<Rectangle> {
        let cursor = self.cursor;
        self.now = now;
        let frame = Event::Window(window::Event::RedrawRequested(now));
        self.with_ui(|ui, renderer| {
            let (state, _) = ui.update(
                &[frame],
                cursor,
                renderer,
                &mut clipboard::Null,
                &mut Vec::new(),
            );
            let user_interface::State::Updated { input_method, .. } = state else {
                panic!("outdated");
            };
            match input_method {
                InputMethod::Disabled => None,
                InputMethod::Enabled { cursor, .. } => Some(cursor),
            }
        })
    }

    fn frame(&mut self, now: Instant) -> RedrawRequest {
        self.now = now;
        self.events(&[Event::Window(window::Event::RedrawRequested(now))])
    }

    /// Frames at 240 Hz from `start` until nothing asks for one, as the shell draws them: the
    /// view is built once, and no frame brings a message. Stops early `until` a time.
    fn frames(
        &mut self,
        start: Instant,
        until: Duration,
        mut see: impl FnMut(Duration, Found),
    ) -> Duration {
        let cursor = self.cursor;
        self.now = start;
        let last = self.with_ui(|ui, renderer| {
            let mut now = start;
            loop {
                let mut messages = Vec::new();
                let (state, _) = ui.update(
                    &[Event::Window(window::Event::RedrawRequested(now))],
                    cursor,
                    renderer,
                    &mut clipboard::Null,
                    &mut messages,
                );
                assert!(messages.is_empty(), "a frame sent {messages:?}");
                let mut found = Found::default();
                ui.operate(renderer, &mut found);
                see(now - start, found);
                let user_interface::State::Updated { redraw_request, .. } = state else {
                    panic!("outdated");
                };
                if redraw_request == RedrawRequest::Wait || now - start + FRAME > until {
                    return now;
                }
                assert!(
                    now - start < Duration::from_secs(5),
                    "never rests"
                );
                now += FRAME;
            }
        });
        self.now = last;
        last - start
    }

    fn play(&mut self, start: Instant) -> Duration {
        self.frames(start, Duration::MAX, |_, _| ())
    }

    fn play_until(&mut self, start: Instant, until: Duration) {
        self.frames(start, until, |_, _| ());
    }

    fn found(&mut self) -> Found {
        self.with_ui(|ui, renderer| {
            let mut found = Found::default();
            ui.operate(renderer, &mut found);
            found
        })
    }

    fn look(&mut self) -> RgbaImage {
        self.look_on(BACK)
    }

    fn look_on(&mut self, back: Color) -> RgbaImage {
        let size = self.theme.frame_size(CONTENT);
        let cursor = self.cursor;
        self.with_ui(|ui, renderer| {
            ui.draw(
                renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                cursor,
            );
            let (width, height) = (size.width as u32, size.height as u32);
            let rgba = renderer.screenshot(Size::new(width, height), 1.0, back);
            RgbaImage::from_raw(width, height, rgba).expect("a full image")
        })
    }

    /// The texts and the plates of the last look with their places. An operation finds no
    /// summary, no time and no plate.
    fn drawn(&mut self) -> Drawn {
        let iced::Renderer::Secondary(renderer) = &mut self.renderer else {
            panic!("a tiny-skia renderer");
        };
        let mut drawn = Drawn::default();
        for layer in renderer.layers() {
            for (quad, color) in &layer.quads {
                drawn.plates.push((quad.bounds, *color));
            }
            for text in layer
                .text
                .iter()
                .flat_map(|item| item.as_slice())
            {
                let Text::Paragraph { paragraph, position, .. } = text else {
                    continue;
                };
                let paragraph = paragraph.upgrade().unwrap();
                let content = paragraph
                    .buffer()
                    .lines
                    .iter()
                    .map(|line| line.text())
                    .collect();
                // The bounds end where the text is cut off, the lines do not.
                let lines: usize = paragraph
                    .buffer()
                    .lines
                    .iter()
                    .filter_map(|line| line.layout_opt())
                    .map(|lines| lines.len())
                    .sum();
                let mut size = paragraph.min_bounds();
                size.height = size
                    .height
                    .max(lines as f32 * paragraph.buffer().metrics().line_height);
                drawn
                    .texts
                    .push((content, Rectangle::new(*position, size)));
            }
        }
        drawn
    }

    /// The same state in a view that never moved.
    fn fresh(&mut self) -> RgbaImage {
        let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
        self.frame(self.now);
        let look = self.look();
        self.cache = cache;
        look
    }

    fn expire(&mut self) {
        while let Some(due) = self.hub.next_exit() {
            self.now = self.now.max(due);
            clock::at(due, || self.send(Message::ExitDue(due)));
            assert!(
                self.hub
                    .next_exit()
                    .is_none_or(|next| next > due),
                "the timer dropped nothing"
            );
        }
    }

    fn at_rest(&mut self, what: &str) {
        let moved = self.look();
        let fresh = self.fresh();
        if moved != fresh {
            let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
            moved
                .save(dir.join("moved.png"))
                .unwrap();
            fresh
                .save(dir.join("fresh.png"))
                .unwrap();
            panic!("{what}: not today's view, see {}", dir.display());
        }
        assert_eq!(
            self.frame(self.now + FRAME),
            RedrawRequest::Wait,
            "{what}: a frame at rest"
        );
        assert!(self.messages.is_empty(), "{what}");
    }

    fn history(&mut self, uids: &[&str]) {
        self.sources.notify.history = self
            .all
            .iter()
            .filter(|entry| uids.contains(&entry.uid.as_str()))
            .cloned()
            .collect();
        self.refresh();
    }

    fn toggle(&mut self, app: &str) {
        let key = self
            .hub
            .notifications()
            .group_key(app)
            .unwrap();
        self.send(Message::Notifications(Note::ToggleGroup(key)));
    }

    fn select(&mut self, ssid: &str) {
        self.send(network(ssid));
    }

    /// As the service does, which scans while Wi-Fi is on and the Hub is open.
    fn set_wifi(&mut self, on: bool) {
        let network = &mut self.sources.net.network;
        network.wifi_enabled = on;
        network.wifi[0].scanning = on;
        self.refresh();
    }

    fn set_adapter(&mut self, set: impl FnOnce(&mut Adapter)) {
        set(self
            .sources
            .net
            .bluetooth
            .adapter
            .as_mut()
            .unwrap());
        self.refresh();
    }

    fn show(&mut self, tab: Tab) {
        self.send(Message::Connections(Conn::Tab(tab)));
    }

    fn connect(&mut self, ssid: &str, connected: bool) {
        for network in &mut self.sources.net.network.wifi[0].networks {
            if network.ssid == ssid {
                network.connected = connected;
                network.state =
                    if connected { ConnState::Connected } else { ConnState::Disconnected };
            }
        }
        self.refresh();
    }
}

fn network(ssid: &str) -> Message {
    Message::Connections(Conn::Network { interface: String::from("wlan0"), ssid: ssid.to_owned() })
}

const ALL: [&str; 5] = ["50-5", "40-4", "30-3", "20-2", "10-1"];

/// One motion that goes both ways.
struct Case {
    name: &'static str,
    /// To on and back.
    lengths: [Duration; 2],
    prepare: fn(&mut Rig),
    set: fn(&mut Rig, bool),
}

fn cases() -> Vec<Case> {
    let case = |name, lengths, prepare, set| Case { name, lengths, prepare, set };
    let nothing: fn(&mut Rig) = |_| ();
    let expanded: fn(&mut Rig) = |rig| rig.toggle("Chat");
    let short_list: fn(&mut Rig) = |rig| {
        rig.sources.net.network.wifi[0]
            .networks
            .truncate(3);
        rig.refresh();
    };
    vec![
        case("a tile", [SHORT, SHORT], nothing, |rig, on| {
            rig.sources.hdr = on;
        }),
        case(
            "a warm tile",
            [SHORT, SHORT],
            nothing,
            |rig, on| {
                rig.sources
                    .system
                    .display
                    .night_light
                    .enabled = on;
                rig.refresh();
            },
        ),
        case(
            "a tile and a switch",
            [KNOB, SHORT],
            nothing,
            Rig::set_wifi,
        ),
        case(
            "a Bluetooth switch",
            [KNOB, SHORT],
            |rig| rig.show(Tab::Bluetooth),
            |rig, on| {
                rig.set_adapter(|adapter| adapter.powered = on);
                // BlueZ reports the scan in an update of its own.
                rig.rebuild();
                rig.set_adapter(|adapter| adapter.discovering = on);
            },
        ),
        case("a tab", [SHORT, SHORT], nothing, |rig, on| {
            let tab = if on { Tab::Audio } else { Tab::Network };
            rig.show(tab);
        }),
        case(
            "a CPU mode",
            [SHORT, SHORT],
            nothing,
            |rig, on| {
                rig.sources.system.cpu_power.mode =
                    Some(if on { PowerMode::Performance } else { PowerMode::Balanced });
                rig.refresh();
            },
        ),
        case(
            "a game boost",
            [SHORT, SHORT],
            nothing,
            |rig, on| {
                let power = &mut rig.sources.system.cpu_power;
                power.mode = Some(if on { PowerMode::Performance } else { PowerMode::Balanced });
                power.boosted = on;
                rig.refresh();
            },
        ),
        case(
            "a CPU mode and an isolation",
            [SHORT, SHORT],
            nothing,
            |rig, on| {
                let system = &mut rig.sources.system;
                system.cpu_power.mode =
                    Some(if on { PowerMode::Performance } else { PowerMode::Balanced });
                system.isolation = on.then_some(Isolation::Off);
                rig.refresh();
            },
        ),
        case("a group", [ENTER, EXIT], nothing, |rig, on| {
            rig.history(if on { &ALL } else { &["50-5", "40-4", "30-3", "10-1"] });
        }),
        case(
            "a stacked group",
            [ENTER, EXIT],
            nothing,
            |rig, on| {
                rig.history(if on { &ALL } else { &["40-4", "20-2"] });
            },
        ),
        case(
            "every group",
            [ENTER, EXIT],
            nothing,
            |rig, on| {
                rig.history(if on { &ALL } else { &[] });
            },
        ),
        case(
            "an open group",
            [ENTER, EXIT],
            nothing,
            |rig, on| {
                if rig
                    .hub
                    .notifications()
                    .group_expanded("Chat")
                    != on
                {
                    rig.toggle("Chat");
                }
            },
        ),
        case(
            "an entry of an open group",
            [ENTER, EXIT],
            expanded,
            |rig, on| {
                rig.history(if on { &ALL } else { &["50-5", "40-4", "20-2", "10-1"] });
            },
        ),
        case(
            "the second last entry",
            [ENTER, EXIT],
            expanded,
            |rig, on| {
                rig.history(if on { &["50-5", "10-1"] } else { &["10-1"] });
            },
        ),
        case(
            "the password field",
            [ENTER, EXIT],
            nothing,
            |rig, on| {
                // A click right after the row changed does nothing.
                let before = if on { 500 * MS } else { Duration::ZERO };
                clock::at(rig.now - before, || rig.connect("Library", !on));
                if on {
                    rig.select("Library");
                }
            },
        ),
        case(
            "the error line",
            [ENTER, EXIT],
            short_list,
            |rig, on| {
                rig.sources.net.network.error = None;
                rig.refresh();
                if on {
                    rig.sources.net.network.error = Some(NetError {
                        interface: "wlan0".into(),
                        ssid: "Cafe Guest".into(),
                        reason: NetErrorReason::Refused(String::from("The network said no")),
                    });
                    rig.refresh();
                } else {
                    rig.select("Cafe Guest");
                }
            },
        ),
    ]
}

/// Each case in both directions, at rest before the change.
fn each(check: impl Fn(&mut Rig, &Case, bool, &str)) {
    let _motion = motion::isolate(State::DEFAULT);
    for case in cases() {
        for on in [true, false] {
            let mut rig = Rig::new(full());
            rig.change(MS, case.prepare);
            rig.change(MS, |rig| (case.set)(rig, !on));
            rig.play(rig.now);
            rig.expire();
            rig.play(rig.now + MS);
            let what = format!("{}, {}", case.name, if on { "on" } else { "off" });
            rig.at_rest(&what);
            check(&mut rig, &case, on, &what);
            motion::set_on(true);
            motion::set_scale(1.0);
        }
    }
}

#[test]
fn every_motion_starts_moves_and_ends_as_a_new_view() {
    each(|rig, case, on, what| {
        let before = rig.look();
        let start = rig.change(500 * MS, |rig| (case.set)(rig, on));
        let length = case.lengths[usize::from(!on)];
        // An arrival is fast at first, and an exit at the end.
        rig.play_until(start, length * if on { 1 } else { 2 } / 3);
        let mid = rig.look();
        assert!(mid != before, "{what}: nothing moved");
        let took = (rig.now - start) + rig.play(rig.now);
        assert!(
            took >= length && took <= length + 4 * FRAME,
            "{what}: {took:?} for {length:?}"
        );
        if let Some(due) = rig.hub.next_exit() {
            assert_eq!(due - start, HOLD, "{what}");
        }
        rig.expire();
        rig.rebuild();
        assert!(mid != rig.look(), "{what}: it jumped");
        rig.at_rest(what);
    });
}

/// Hyprland blurs nothing behind a pixel of a fifth or less.
const FROST: u8 = 0x33;

#[test]
fn no_motion_makes_a_hole_in_the_frost() {
    each(|rig, case, on, what| {
        // The frame has round corners and a light edge.
        let corner = rig.theme.sizes.panel_radius.ceil() as u32;
        let start = rig.change(500 * MS, |rig| (case.set)(rig, on));
        for part in 0..=3 {
            rig.play_until(start + SHORT * part / 4, Duration::ZERO);
            let look = rig.look_on(Color::TRANSPARENT);
            let (width, height) = look.dimensions();
            let edge = |x: u32, y: u32| {
                let (x, y) = (x.min(width - 1 - x), y.min(height - 1 - y));
                x < 1 || y < 1 || (x < corner && y < corner)
            };
            let least = look
                .enumerate_pixels()
                .filter(|(x, y, _)| !edge(*x, *y))
                .map(|(.., pixel)| pixel.0[3])
                .min();
            assert!(least > Some(FROST), "{what}, {part}: {least:?}");
        }
    });
}

/// What leaves needs a frame that shows it gone, however short its exit is.
#[test]
fn a_low_motion_scale_keeps_the_wait_for_frames() {
    each(|rig, case, on, what| {
        motion::set_scale(0.01);
        rig.rebuild();
        let start = rig.change(500 * MS, |rig| (case.set)(rig, on));
        let leaves = case.lengths[usize::from(!on)] == EXIT;
        assert_eq!(
            rig.hub
                .next_exit()
                .map(|due| due - start),
            leaves.then(|| motion::length(EXIT) + 50 * MS),
            "{what}"
        );
    });
}

#[test]
fn every_motion_turns_back_on_its_way() {
    each(|rig, case, on, what| {
        let start = rig.change(500 * MS, |rig| (case.set)(rig, on));
        rig.play_until(start, SHORT / 2);
        let turn = rig.change(MS, |rig| (case.set)(rig, !on));
        rig.play(turn);
        rig.expire();
        rig.rebuild();
        rig.play(rig.now + FRAME);
        rig.at_rest(what);
    });
}

#[test]
fn with_motion_off_every_change_is_one_frame() {
    for off in [State { scale: 1.0, on: false }, State { scale: 0.0, on: true }] {
        each(|rig, case, on, what| {
            motion::set_on(off.on);
            motion::set_scale(off.scale);
            rig.rebuild();
            let start = rig.change(500 * MS, |rig| (case.set)(rig, on));
            assert_eq!(
                rig.hub.next_exit(),
                None,
                "{what}: left something"
            );
            assert_eq!(
                rig.play(start),
                Duration::ZERO,
                "{what}: more than a frame"
            );
            rig.at_rest(what);
        });
    }
}

#[test]
fn a_change_of_the_motion_settings_ends_every_motion() {
    let changes: [fn(); 3] =
        [|| motion::set_on(false), || motion::set_scale(0.0), || motion::set_scale(3.0)];
    for change in changes {
        each(|rig, case, on, what| {
            let start = rig.change(500 * MS, |rig| (case.set)(rig, on));
            rig.play_until(start, SHORT / 3);
            change();
            // As the shell does, which then draws the Hub again.
            rig.hub.end_exits();
            assert_eq!(rig.hub.next_exit(), None, "{what}");
            assert_eq!(
                rig.play(rig.now + FRAME),
                Duration::ZERO,
                "{what}: it went on"
            );
            rig.at_rest(what);
        });
    }
}

#[test]
fn a_surface_without_frames_shows_the_end_in_its_first_one() {
    each(|rig, case, on, what| {
        rig.change(500 * MS, |rig| (case.set)(rig, on));
        rig.rebuild();
        rig.expire();
        rig.rebuild();
        rig.frame(rig.now + Duration::from_secs(9));
        // A presence asks for one frame more, for what its last step brought under the pointer.
        rig.at_rest(what);
    });
}

#[test]
fn a_tile_eases_its_fill() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    let icon = rig.found().text("hdr_off").unwrap();
    let red = |rig: &mut Rig| {
        rig.look()
            .get_pixel(icon.x as u32 + 60, icon.center_y() as u32)
            .0[0]
    };
    for on in [true, false] {
        let from = red(&mut rig);
        let start = rig.change(MS, |rig| rig.sources.hdr = on);
        rig.frame(start);
        assert_eq!(red(&mut rig), from);
        rig.frame(start + SHORT / 2);
        let mid = red(&mut rig);
        rig.frame(start + SHORT);
        let to = red(&mut rig);
        assert!(from.abs_diff(to) > 100, "{from} {to}");
        assert!(
            mid.abs_diff(from.midpoint(to)) <= 2,
            "{from} {mid} {to}"
        );
    }
}

#[test]
fn a_tile_that_changes_under_a_press_does_not_flash() {
    let _motion = motion::isolate(State::DEFAULT);
    for on in [false, true] {
        let mut rig = Rig::new(full());
        rig.sources.hdr = !on;
        rig.rebuild();
        rig.play(rig.now + SHORT);
        let icon = if on { "hdr_off" } else { "hdr_on" };
        let icon = rig.found().text(icon).unwrap();
        let red = |rig: &mut Rig| {
            rig.look()
                .get_pixel(icon.x as u32 + 60, icon.center_y() as u32)
                .0[0]
        };
        over(&mut rig, icon.center());
        rig.events(&[press()]);
        rig.events(&[release()]);
        // A release fades from the real time, so a clock read before it can be too early.
        rig.now = Instant::now();
        assert!(matches!(
            clicks(&mut rig).as_slice(),
            [Message::Controls(_)]
        ));
        rig.play_until(rig.now, 3 * FRAME);
        let mut seen = vec![red(&mut rig)];
        let start = rig.change(MS, |rig| rig.sources.hdr = on);
        for at in 1..60 {
            rig.frame(start + at * FRAME);
            seen.push(red(&mut rig));
        }
        assert!(seen[0].abs_diff(seen[59]) > 100, "{seen:?}");
        // The end of a press alone lightens a bright tile by about 1 a frame.
        assert!(
            seen.is_sorted_by(|a, b| if on { *a <= b + 2 } else { *b <= a + 2 }),
            "to {on}: {seen:?}"
        );
    }
}

/// The red of a switch's track, and the first and last column of its knob if that stands out.
/// The switch ends at `right`, in the row of the last text that is `name`.
fn switch(rig: &mut Rig, name: &str, right: u32) -> (u8, Option<[u32; 2]>) {
    let (_, row) = rig
        .found()
        .texts
        .into_iter()
        .rfind(|(text, _)| text == name)
        .unwrap();
    let look = rig.look();
    let left = right - 44;
    let middle = row.center_y().round() as u32;
    // Above the knob, which is 20 high at most, and inside the border of 2.
    let track = look.get_pixel(left + 22, middle - 11).0;
    let mut knob = (2..42).filter(|x| {
        look.get_pixel(left + x, middle)
            .0
            .iter()
            .zip(track)
            .any(|(knob, track)| knob.abs_diff(track) > 24)
    });
    let first = knob.next();
    let last = knob.next_back();
    (track[0], first.zip(last).map(<[u32; 2]>::from))
}

#[test]
fn a_switch_moves_while_its_status_comes_and_goes() {
    type Set = fn(&mut Rig, bool);
    let _motion = motion::isolate(State::DEFAULT);
    let theme = Theme::default();
    let edge = (theme.frame_size(CONTENT).width - theme.sizes.panel_padding) as u32 - 12;
    let wifi: [Set; 2] = [Rig::set_wifi, |_, _| ()];
    let bluetooth: [Set; 2] = [
        |rig, on| rig.set_adapter(|adapter| adapter.powered = on),
        |rig, on| rig.set_adapter(|adapter| adapter.discovering = on),
    ];
    for (name, tab, right, [set, later]) in
        [("Wi-Fi", Tab::Network, edge - 12, wifi), ("Bluetooth", Tab::Bluetooth, edge, bluetooth)]
    {
        let mut rig = Rig::new(full());
        rig.change(MS, |rig| rig.show(tab));
        rig.play(rig.now);
        for on in [false, true] {
            let (from, Some(knob_from)) = switch(&mut rig, name, right) else {
                panic!("no knob");
            };
            let start = rig.change(MS, |rig| set(rig, on));
            rig.play_until(start, 2 * FRAME);
            rig.change(MS, |rig| later(rig, on));
            rig.frame(start + SHORT / 4);
            let (_, knob_early) = switch(&mut rig, name, right);
            // Half way the knob is about as bright as its track.
            rig.frame(start + SHORT / 2);
            let (half, _) = switch(&mut rig, name, right);
            rig.play(rig.now + FRAME);
            let (to, Some(knob_to)) = switch(&mut rig, name, right) else {
                panic!("no knob");
            };
            assert!(
                from.abs_diff(to) > 100 && half.abs_diff(from.midpoint(to)) <= 2,
                "{name}, {on}: the track went {from} {half} {to}"
            );
            assert!(
                knob_early.is_some_and(|early| (0..2).all(|end| {
                    early[end].abs_diff(knob_from[end]) > 2 && early[end].abs_diff(knob_to[end]) > 2
                })),
                "{name}, {on}: the knob went {knob_from:?} {knob_early:?} {knob_to:?}"
            );
        }
    }
}

#[test]
fn a_tab_that_comes_and_goes_draws_at_any_moment() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    let devices = |rig: &mut Rig, some: bool| {
        rig.sources.system.peripherals = if some { hub_common::peripherals() } else { Vec::new() };
        rig.refresh();
    };
    for slides in [false, true] {
        let settle = |rig: &mut Rig, start: Instant, tabs: bool, what: &str| {
            rig.frame(start);
            rig.look();
            if !slides {
                rig.play(start + FRAME);
                rig.at_rest(what);
            } else {
                rig.play_until(start + FRAME, SHORT / 3);
                rig.look();
            }
            assert_eq!(
                rig.found().text("Devices").is_some(),
                tabs,
                "{what}"
            );
        };
        let start = rig.change(MS, |rig| rig.show(Tab::Audio));
        settle(&mut rig, start, false, "the last of three tabs");
        let start = rig.change(MS, |rig| devices(rig, true));
        settle(&mut rig, start, true, "a fourth tab");
        let start = rig.change(MS, |rig| rig.show(Tab::Devices));
        settle(&mut rig, start, true, "the fourth of them");
        let start = rig.change(MS, |rig| devices(rig, false));
        assert_eq!(rig.hub.tab(), Tab::Network);
        settle(&mut rig, start, false, "the first of three again");
    }
    rig.play(rig.now + FRAME);
    rig.at_rest("after them all");
}

/// The timers a task holds, run to their end.
async fn timers(task: Task<Message>) -> Vec<Instant> {
    let Some(stream) = into_stream(task) else {
        return Vec::new();
    };
    stream
        .filter_map(async |action| match action {
            Action::Output(Message::ExitDue(due)) => Some(due),
            _ => None,
        })
        .collect()
        .await
}

#[tokio::test]
async fn one_timer_waits_for_the_first_exit() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.sources.notify.history.pop();
    let task = rig.refresh_task();
    assert!(
        timers(task).await.is_empty(),
        "nothing on screen left"
    );
    rig.toggle("Chat");
    rig.expire();

    let toggle = |rig: &mut Rig| {
        let key = rig
            .hub
            .notifications()
            .group_key("Chat")
            .unwrap();
        rig.send_task(Message::Notifications(Note::ToggleGroup(key)))
    };
    let closed = toggle(&mut rig);
    let due = rig.hub.next_exit().unwrap();
    rig.sources.notify.history.pop();
    let mail = rig.refresh_task();
    assert!(
        timers(mail).await.is_empty(),
        "the first timer goes on"
    );
    assert_eq!(timers(closed).await, [due]);
    rig.expire();

    rig.sources.notify.history.pop();
    rig.sources.notify.history.pop();
    let power = rig.refresh_task();
    let due = rig.hub.next_exit().unwrap();
    assert_eq!(timers(power).await, [due]);
}

/// The timer that was on its way when the Hub closed never reports to the next one.
#[tokio::test]
async fn a_hub_that_opens_again_times_its_first_exit() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.history(&[]);
    assert!(rig.hub.next_exit().is_some());
    rig.hub.close();
    rig.open();
    assert_eq!(rig.hub.next_exit(), None);

    rig.history(&ALL);
    rig.sources.notify.history.clear();
    let exit = rig.refresh_task();
    let due = rig.hub.next_exit().unwrap();
    assert_eq!(timers(exit).await, [due]);
}

fn notes(count: usize) -> Vec<Arc<Entry>> {
    (0..count)
        .map(|at| {
            Arc::new(entry(
                &format!("{at}-1"),
                &format!("App {at}"),
                &format!("Note {at}"),
                "",
                1,
            ))
        })
        .collect()
}

/// The heights of the cards on screen, along a line left of what they hold.
fn cards(look: &RgbaImage) -> Vec<u32> {
    const X: u32 = 36;
    let empty = look.get_pixel(X, 60);
    let mut heights = Vec::new();
    let mut height = 0;
    for y in 70..600 {
        if look.get_pixel(X, y) != empty {
            height += 1;
        } else if height > 0 {
            heights.push(std::mem::take(&mut height));
        }
    }
    heights
}

#[test]
fn clear_all_runs_every_exit_together() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut one = Rig::new(full());
    let mut many = Rig::new(full());
    for (rig, count) in [(&mut one, 1), (&mut many, 100)] {
        rig.sources.notify.history = notes(count);
        rig.change(MS, Rig::refresh);
        rig.play(rig.now);
        rig.expire();
        assert_eq!(rig.hub.notifications().groups().count(), count);
    }
    let whole = cards(&one.look())[0];
    let start = many.now.max(one.now) + MS;
    for rig in [&mut one, &mut many] {
        rig.now = start;
        rig.change(Duration::ZERO, |rig| rig.history(&[]));
        assert_eq!(rig.hub.next_exit(), Some(start + HOLD));
    }
    let mut last = whole;
    for at in (0..EXIT.as_millis() as u32).step_by(20) {
        let height = [&mut one, &mut many].map(|rig| {
            rig.play_until(start + at * MS, Duration::ZERO);
            let cards = cards(&rig.look());
            // The corners of a thin card are round where the line crosses them.
            assert!(
                cards
                    .iter()
                    .all(|height| height.abs_diff(cards[0]) <= 1),
                "{at} ms: {cards:?}"
            );
            cards[0]
        });
        assert!(
            height[0].abs_diff(height[1]) <= 1,
            "{at} ms: {height:?}"
        );
        assert!(height[0] <= last, "{at} ms");
        last = height[0];
    }
    assert!(last < whole / 2);
    for mut rig in [one, many] {
        assert!(
            rig.play(start + EXIT) <= FRAME,
            "all are out in time"
        );
        assert!(
            rig.found()
                .text("All caught up")
                .is_none()
        );
        rig.expire();
        assert!(
            rig.found()
                .text("All caught up")
                .is_some()
        );
        rig.at_rest("all cleared");
    }
}

fn press() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
}

fn release() -> Event {
    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
}

fn over(rig: &mut Rig, point: Point) {
    rig.cursor = mouse::Cursor::Available(point);
    rig.events(&[Event::Mouse(mouse::Event::CursorMoved { position: point })]);
}

/// The hover messages of what comes under a pointer at rest are not of interest here.
fn clicks(rig: &mut Rig) -> Vec<Message> {
    std::mem::take(&mut rig.messages)
        .into_iter()
        .filter(|message| !matches!(message, Message::Notifications(Note::Hover(..))))
        .collect()
}

fn deliver(rig: &mut Rig) {
    for message in std::mem::take(&mut rig.messages) {
        rig.send(message);
    }
}

#[test]
fn a_press_held_on_a_row_goes_to_no_neighbour() {
    let _motion = motion::isolate(State::DEFAULT);
    // The rows are all as high, so the third one comes under the pointer when the first one goes.
    let row = |uid: &str| Arc::new(entry(uid, "Chat", "Hello", "", 1));
    let rows = ["1-1", "2-2", "3-3", "4-4"].map(row);
    for (gone, fires) in [("1-1", false), ("4-4", true)] {
        let mut rig = Rig::new(full());
        rig.sources.notify.history = rows.to_vec();
        rig.change(MS, |rig| {
            rig.refresh();
            rig.toggle("Chat");
        });
        rig.expire();
        rig.play(rig.now);
        let cards = cards(&rig.look());
        assert_eq!(cards.len(), 1);
        // The card holds its padding, the header and four rows with a gap above each.
        let pitch = (cards[0] as f32 - 2.0 * 16.0 - 40.0) / 4.0;
        let top = rig
            .found()
            .text("expand_less")
            .unwrap()
            .center_y()
            + 20.0
            + 8.0;
        let second = Point::new(200.0, top + 1.5 * pitch - 4.0);
        over(&mut rig, second);
        deliver(&mut rig);
        let closes = |rig: &mut Rig| -> Vec<Point> {
            rig.found()
                .texts
                .iter()
                .filter(|(text, bounds)| text == "close" && bounds.y > top && bounds.x < 480.0)
                .map(|(_, bounds)| bounds.center())
                .collect()
        };
        let [close] = closes(&mut rig)[..] else {
            panic!("one row shows its close button");
        };
        over(&mut rig, close);
        rig.messages.clear();
        rig.events(&[press()]);
        assert!(rig.messages.is_empty());
        let start = rig.change(MS, |rig| {
            rig.sources
                .notify
                .history
                .retain(|entry| entry.uid != gone);
            rig.refresh();
        });
        for at in 0..60 {
            if at == 40 {
                rig.expire();
            }
            rig.frame(start + at * FRAME);
            deliver(&mut rig);
        }
        assert_eq!(
            closes(&mut rig),
            [close],
            "a close button is there again"
        );
        rig.events(&[release()]);
        let key = rig
            .hub
            .notifications()
            .entry_key("2-2")
            .unwrap();
        let sent = std::mem::take(&mut rig.messages);
        if fires {
            assert!(
                matches!(
                    sent.as_slice(),
                    [Message::Notifications(Note::Entry(to, EntryMessage::Close))] if *to == key
                ),
                "{sent:?}"
            );
        } else {
            assert!(sent.is_empty(), "{sent:?}");
        }
    }
}

const LONG: &str = "A summary that is much longer than the line it has in the card of the Hub";

/// Cards of one app, open when there is more than one.
fn chat(entries: Vec<Entry>) -> Rig {
    let mut rig = Rig::new(full());
    let open = entries.len() > 1;
    rig.sources.notify.history = entries
        .into_iter()
        .map(Arc::new)
        .collect();
    rig.change(MS, |rig| {
        rig.refresh();
        if open {
            rig.toggle("Chat");
        }
    });
    rig.expire();
    rig.play(rig.now);
    rig
}

/// Moves the pointer, and draws once the hover it brings has rested.
fn hover(rig: &mut Rig, point: Point) -> (RgbaImage, Drawn) {
    over(rig, point);
    deliver(rig);
    rig.play(rig.now + FRAME);
    (rig.look(), rig.drawn())
}

#[test]
fn a_hover_lights_the_card_and_moves_nothing() {
    let _motion = motion::isolate(State::DEFAULT);
    let body = "A text that is long enough to take more than one line of the card. ";
    let entry = |uid: &str, summary: &str, body: &str| {
        let mut entry = entry(uid, "Chat", summary, body, 4);
        entry.actions = vec![hub_common::action("open", "Open")];
        entry
    };
    let bare = |uid: &str, summary: &str| hub_common::entry(uid, "Chat", summary, "", 4);
    let group = |face| vec![face, entry("2-2", "Below", body)];
    // The third is how far the arrow is below the close button, or none beside it.
    let cases = [
        (
            "an arrow",
            vec![entry("1-1", LONG, body)],
            Some(true),
        ),
        (
            "no arrow",
            vec![entry("1-1", "Hello", "Text")],
            None,
        ),
        ("a low card", vec![bare("1-1", LONG)], Some(false)),
        (
            "a row with an arrow",
            group(entry("1-1", LONG, body)),
            Some(true),
        ),
        (
            "a row without one",
            group(entry("1-1", "Hello", "Text")),
            None,
        ),
        ("a low row", group(bare("1-1", LONG)), Some(false)),
        (
            "a low row without an arrow",
            group(bare("1-1", "Hello")),
            None,
        ),
    ];
    for (name, entries, arrow) in cases {
        let row = entries.len() > 1;
        let mut rig = chat(entries);
        let rest = rig.look();
        let before = rig.drawn();
        // The first card starts at 72, and its first row below the header.
        let card = before.card(Point::new(100.0, if row { 150.0 } else { 90.0 }));
        assert_eq!(card.width < 440.0, row, "{name}");
        assert_eq!(before.text("close", card), None, "{name}");
        let time = if row { "4m" } else { "Chat · 4m" };
        assert!(before.text(time, card).is_some(), "{name}");

        let edges = [
            Point::new(card.x + 3.0, card.center_y()),
            Point::new(card.center_x(), card.y + 3.0),
            Point::new(card.center_x(), card.y + card.height - 3.0),
            Point::new(card.x + 30.0, card.y + 25.0),
        ];
        for point in edges {
            let (lit, mut after) = hover(&mut rig, point);
            let close = after
                .text("close", card)
                .unwrap_or_else(|| panic!("{name}: no close button from {point:?}"))
                .center();
            after
                .texts
                .retain(|(text, place)| text != "close" || place.center() != close);
            assert_eq!(after.texts, before.texts, "{name}: a text moved");
            let place = |plates: &[(Rectangle, Background)]| -> Vec<Rectangle> {
                plates
                    .iter()
                    .map(|(at, _)| *at)
                    .collect()
            };
            assert_eq!(
                place(&after.plates),
                place(&before.plates),
                "{name}: a plate moved"
            );
            let changed: Vec<_> = before
                .plates
                .iter()
                .zip(&after.plates)
                .filter(|(before, after)| before != after)
                .map(|((at, _), _)| *at)
                .collect();
            assert_eq!(
                changed,
                [card],
                "{name}: only the card gets lighter"
            );
            let probe = |look: &RgbaImage| {
                look.get_pixel(card.center_x() as u32, card.y as u32 + 5)
                    .0
            };
            let step = probe(&lit)[1].saturating_sub(probe(&rest)[1]);
            assert!(
                (4..=9).contains(&step),
                "{name}: a step of {step}"
            );

            let right = card.x + card.width - close.x;
            let top = close.y - card.y;
            let inset = if row { 8.0 } else { 10.0 };
            assert!(
                (right - inset - 14.0).abs() < 0.1,
                "{name}: {right} from the right"
            );
            assert!(
                (top - right).abs() < 2.0,
                "{name}: {top} from the top"
            );
            let found = after
                .text("expand_more", card)
                .map(|arrow| arrow.center() - close);
            match (arrow, found) {
                (Some(true), Some(at)) => {
                    assert!(at.x.abs() < 0.1 && at.y >= 32.0, "{name}: {at:?}")
                }
                (Some(false), Some(at)) => {
                    assert!(at.x < -32.0 && at.y.abs() < 0.1, "{name}: {at:?}")
                }
                (None, None) => {}
                _ => panic!("{name}: {found:?}"),
            }

            hover(&mut rig, close);
            let held = rig.drawn();
            assert_eq!(
                held.text("close", card)
                    .map(|close| close.center()),
                Some(close),
                "{name}: the button stays under the pointer"
            );
            assert_eq!(
                probe(&rig.look()),
                probe(&lit),
                "{name}: and so does the tint"
            );

            // A leave fades from the real time.
            rig.now = Instant::now();
            over(&mut rig, Point::new(800.0, 5.0));
            deliver(&mut rig);
            let faded = rig.play(rig.now);
            assert!(faded >= QUICK, "{name}: {faded:?}");
            assert!(
                faded < QUICK + Duration::from_millis(100),
                "{name}: {faded:?}"
            );
            rig.at_rest(name);
            assert!(rig.look() == rest, "{name}: the rest is back");
        }
    }
}

#[test]
fn a_click_on_the_shown_close_button_closes_that_entry() {
    let _motion = motion::isolate(State::DEFAULT);
    let line = |uid: &str| entry(uid, "Chat", "Hello", "", 4);
    for uids in [&["1-1"][..], &["1-1", "2-2", "3-3"]] {
        for (at, uid) in uids.iter().enumerate() {
            let mut rig = chat(
                uids.iter()
                    .map(|uid| line(uid))
                    .collect(),
            );
            rig.look();
            let first = if uids.len() > 1 { 150.0 } else { 90.0 };
            let mut card = rig
                .drawn()
                .card(Point::new(100.0, first));
            card.y += at as f32 * (card.height + 8.0);
            let (_, drawn) = hover(&mut rig, card.center());
            let close = drawn
                .text("close", card)
                .unwrap()
                .center();
            over(&mut rig, close);
            assert!(
                rig.messages.is_empty(),
                "{uid}: {:?}",
                rig.messages
            );
            rig.events(&[press()]);
            rig.events(&[release()]);
            let key = rig
                .hub
                .notifications()
                .entry_key(uid)
                .unwrap();
            let sent = std::mem::take(&mut rig.messages);
            assert!(
                matches!(
                    sent.as_slice(),
                    [Message::Notifications(Note::Entry(to, EntryMessage::Close))] if *to == key
                ),
                "{uid}: {sent:?}"
            );
        }
    }
}

#[test]
fn only_a_stack_takes_a_click() {
    let _motion = motion::isolate(State::DEFAULT);
    for (count, takes) in [(1, false), (2, true)] {
        let mut rig = Rig::new(full());
        rig.sources.notify.history = ["1-1", "2-2"][..count]
            .iter()
            .map(|uid| {
                let mut entry = entry(uid, "Chat", "Hello", "Text", 4);
                entry.actions = vec![hub_common::action("open", "Open")];
                Arc::new(entry)
            })
            .collect();
        rig.change(MS, Rig::refresh);
        rig.expire();
        rig.play(rig.now);
        let bare = Point::new(300.0, 90.0);
        hover(&mut rig, bare);
        let hand = if takes { mouse::Interaction::Pointer } else { mouse::Interaction::None };
        assert_eq!(rig.pointer(), hand);
        assert_eq!(rig.takes(&press()), takes);
        rig.events(&[release()]);
        let sent = std::mem::take(&mut rig.messages);
        assert_eq!(sent.len(), usize::from(takes), "{sent:?}");
        assert!(
            sent.iter()
                .all(|sent| matches!(sent, Message::Notifications(Note::ToggleGroup(_)))),
            "{sent:?}"
        );
        let open = rig
            .found()
            .text("Open")
            .unwrap()
            .center();
        over(&mut rig, open);
        assert_eq!(rig.pointer(), mouse::Interaction::Pointer);
        rig.events(&[press(), release()]);
        let sent = std::mem::take(&mut rig.messages);
        assert!(
            matches!(
                sent.as_slice(),
                [Message::Notifications(Note::Entry(_, EntryMessage::Action(0)))]
            ),
            "{sent:?}"
        );
    }
}

/// The close button goes when the pointer leaves the card, and comes back with it.
#[test]
fn a_press_on_the_arrow_outlives_the_close_button() {
    let _motion = motion::isolate(State::DEFAULT);
    let body = "A text that is long enough to take more than one line of the card. ".repeat(3);
    let mut rig = chat(vec![entry("1-1", "Chat", "Hello", &body, 4)]);
    let arrow = rig
        .found()
        .text("expand_more")
        .unwrap()
        .center();
    hover(&mut rig, arrow);
    rig.events(&[press()]);
    let (_, away) = hover(&mut rig, Point::new(800.0, 5.0));
    assert!(
        away.texts
            .iter()
            .all(|(text, at)| text != "close" || at.x > 480.0)
    );
    hover(&mut rig, arrow);
    rig.events(&[release()]);
    let sent = std::mem::take(&mut rig.messages);
    assert!(
        matches!(
            sent.as_slice(),
            [Message::Notifications(Note::Entry(_, EntryMessage::ToggleExpand))]
        ),
        "{sent:?}"
    );
}

/// The pointer rests while the cards under it change.
#[test]
fn the_hover_follows_the_card_under_the_pointer() {
    let _motion = motion::isolate(State::DEFAULT);
    let line = |uid: &str| Arc::new(entry(uid, "Chat", "Hello", "", 4));
    let mut rig = Rig::new(full());
    rig.sources.notify.history = vec![line("1-1"), line("2-2")];
    rig.change(MS, Rig::refresh);
    rig.expire();
    rig.play(rig.now);
    // A row that slides under the pointer tells of its hover in a frame.
    let closes = |rig: &mut Rig| -> usize {
        for _ in 0..80 {
            rig.frame(rig.now + FRAME);
            deliver(rig);
        }
        rig.expire();
        rig.found()
            .texts
            .iter()
            .filter(|(text, place)| text == "close" && place.x < 480.0)
            .count()
    };
    let rest = Point::new(60.0, 100.0);
    hover(&mut rig, rest);
    assert_eq!(closes(&mut rig), 1, "the stack");
    rig.change(MS, |rig| {
        rig.sources
            .notify
            .history
            .insert(0, line("3-3"));
        rig.refresh();
    });
    assert_eq!(closes(&mut rig), 1, "its new face");
    rig.change(MS, |rig| rig.toggle("Chat"));
    assert_eq!(
        closes(&mut rig),
        1,
        "only the button of the header"
    );
    // An open group has no tint of its own, so its header asks for nothing.
    over(&mut rig, rest + Vector::new(100.0, 0.0));
    assert!(rig.messages.is_empty(), "{:?}", rig.messages);
    assert_eq!(rig.frame(rig.now + FRAME), RedrawRequest::Wait);
    hover(&mut rig, rest + Vector::new(0.0, 60.0));
    assert_eq!(closes(&mut rig), 2, "and of the row");
    hover(&mut rig, rest);
    assert_eq!(closes(&mut rig), 1, "the row is left");
    rig.change(MS, |rig| rig.toggle("Chat"));
    assert_eq!(closes(&mut rig), 1, "the stack again");
    hover(&mut rig, Point::new(800.0, 5.0));
    assert_eq!(closes(&mut rig), 0, "nothing");
}

/// What the Hub measures decides about the expand button, and must be what the card shows.
#[test]
fn the_expand_button_comes_exactly_when_something_is_cut() {
    let _motion = motion::isolate(State::DEFAULT);
    let words = "The words go on ".repeat(20);
    let mut seen = [0; 2];
    for (open, body) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut entries = vec![entry("1-1", "Chat", "Hello", "", 4)];
        if open {
            entries.push(entry("2-2", "Chat", "Below", "", 4));
        }
        let mut rig = chat(entries);
        // Around the end of the line, and of the third line.
        let lengths = if body { 130..200 } else { 24..60 };
        for length in lengths {
            let text = words[..length].trim_end();
            replace(&mut rig, "1-1", |entry| {
                let changed = if body { &mut entry.body } else { &mut entry.summary };
                text.clone_into(changed);
            });
            rig.play(rig.now);
            rig.look();
            let drawn = rig.drawn();
            let card = drawn.card(Point::new(100.0, if open { 150.0 } else { 90.0 }));
            let arrow = drawn
                .text("expand_more", card)
                .is_some();
            let cut = if body {
                drawn.text(text, card).unwrap().height > 3.0 * 13.0 * 1.3 * 1.2 + 0.5
            } else {
                let title = drawn.text(text, card).unwrap();
                let time = if open { "4m" } else { "Chat · 4m" };
                let time = drawn.text(time, card).unwrap();
                // The arrow of a low card takes its own place from the line.
                let taken = if arrow { 28.0 + 8.0 } else { 0.0 };
                title.width > time.x + taken - 8.0 - title.x + 0.5
            };
            assert_eq!(
                arrow, cut,
                "{length} characters, open {open}, body {body}"
            );
            seen[usize::from(cut)] += 1;
        }
    }
    assert!(seen[0] > 20 && seen[1] > 20, "{seen:?}");
}

/// Presses `target`, lets `change` happen under the press, and tells what the release sends.
fn press_through(rig: &mut Rig, target: Point, change: impl FnOnce(&mut Rig)) -> Vec<Message> {
    over(rig, target);
    rig.events(&[press()]);
    rig.change(MS, change);
    rig.frame(rig.now);
    rig.messages.clear();
    rig.events(&[release()]);
    clicks(rig)
}

#[test]
fn a_battery_that_reports_keeps_the_press_beside_it() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.sources
        .net
        .bluetooth
        .devices
        .truncate(3);
    rig.change(MS, |rig| {
        rig.refresh();
        rig.show(Tab::Bluetooth);
    });
    rig.play(rig.now);
    let (_, mouse) = rig
        .found()
        .texts
        .into_iter()
        .rfind(|(text, _)| text == "close")
        .unwrap();
    let sent = press_through(&mut rig, mouse.center(), |rig| {
        rig.sources.net.bluetooth.devices[2].battery = Some(70);
        rig.refresh();
    });
    assert!(rig.found().text("70%").is_some());
    assert!(
        matches!(
            sent.as_slice(),
            [Message::Connections(Conn::Forget(path))] if path.ends_with("dev_3")
        ),
        "{sent:?}"
    );
}

#[test]
fn a_press_on_disconnect_does_not_become_a_forget() {
    let _motion = motion::isolate(State::DEFAULT);
    for tab in [Tab::Network, Tab::Bluetooth] {
        let mut rig = Rig::new(full());
        rig.change(MS, |rig| {
            rig.refresh();
            rig.show(tab);
        });
        rig.play(rig.now);
        let button = rig.found().text("Disconnect").unwrap();
        let place = Point::new(button.x + button.width - 2.0, button.center_y());
        let sent = press_through(&mut rig, place, |rig| {
            let net = &mut rig.sources.net;
            let home = &mut net.network.wifi[0].networks[1];
            home.connected = false;
            home.state = ConnState::Disconnected;
            let headphones = &mut net.bluetooth.devices[0];
            headphones.connected = false;
            headphones.state = BtState::Disconnected;
            rig.refresh();
        });
        let cross = rig
            .found()
            .texts
            .into_iter()
            .find(|(text, at)| text == "close" && at.expand(8.0).contains(place));
        assert!(cross.is_some(), "{tab:?} shows the X there");
        assert!(sent.is_empty(), "{tab:?} {sent:?}");
    }
}

#[test]
fn a_press_on_a_device_goes_to_no_other_device() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.change(MS, |rig| rig.show(Tab::Bluetooth));
    rig.play(rig.now);
    let keyboard = rig.found().text("keyboard").unwrap();
    let sent = press_through(&mut rig, keyboard.center(), |rig| {
        let pad = hub_common::device("/org/bluez/hci0/dev_9", "A pad", "", true, true);
        rig.sources
            .net
            .bluetooth
            .devices
            .insert(0, pad);
        rig.refresh();
    });
    assert!(rig.found().text("keyboard").unwrap().y > keyboard.y + 50.0);
    assert!(sent.is_empty(), "{sent:?}");

    let mut rig = Rig::new(full());
    rig.change(MS, |rig| rig.show(Tab::Audio));
    rig.play(rig.now);
    let speakers = rig.found().text("check").unwrap();
    let sent = press_through(&mut rig, speakers.center(), |rig| {
        rig.sources
            .audio
            .sinks
            .insert(0, hub_common::info("sink.dock", "Dock"));
        rig.refresh();
    });
    assert!(rig.found().text("check").unwrap().y > speakers.y + 40.0);
    assert!(sent.is_empty(), "{sent:?}");
}

#[test]
fn the_first_notification_leaves_the_hover_beside_it_to_fade() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.change(MS, |rig| rig.history(&[]));
    rig.expire();
    rig.play(rig.now);
    let red = |rig: &mut Rig| {
        let button = rig
            .found()
            .text("notifications_paused")
            .unwrap();
        rig.look()
            .get_pixel(button.center_x() as u32, button.y as u32 - 4)
            .0[0]
    };
    let rest = red(&mut rig);
    let button = rig
        .found()
        .text("notifications_paused")
        .unwrap();
    over(&mut rig, button.center());
    rig.play(rig.now + MS);
    let lit = red(&mut rig);
    assert!(lit > rest + 4, "{rest} {lit}");
    let start = rig.change(MS, |rig| rig.history(&["20-2"]));
    rig.cursor = mouse::Cursor::Unavailable;
    rig.frame(start);
    assert_eq!(red(&mut rig), lit);
    rig.frame(start + QUICK / 2);
    let half = red(&mut rig);
    assert!(
        half.abs_diff(rest.midpoint(lit)) <= 1,
        "{rest} {half} {lit}"
    );
}

#[test]
fn a_double_click_on_clear_all_only_clears() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    let clear = rig.found().text("clear_all").unwrap();
    let quiet = rig
        .found()
        .text("notifications_paused")
        .unwrap();
    over(&mut rig, clear.center());
    rig.events(&[press()]);
    rig.events(&[release()]);
    let first = clicks(&mut rig);
    assert!(
        matches!(
            first.as_slice(),
            [Message::Notifications(Note::Clear)]
        ),
        "{first:?}"
    );
    let start = rig.change(MS, |rig| rig.history(&[]));
    for after in [0, 100, 300] {
        rig.frame(start + after * MS);
        rig.events(&[press()]);
        rig.events(&[release()]);
        let second = clicks(&mut rig);
        assert!(second.is_empty(), "after {after} ms: {second:?}");
    }
    let found = rig.found();
    assert_eq!(found.text("clear_all"), None);
    assert_eq!(found.text("notifications_paused"), Some(quiet));
}

#[test]
fn a_press_on_details_does_not_refresh_when_the_install_ends() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.sources.system.updates.total = 0;
    rig.install = Some(View { active: true, indeterminate: false, ..View::default() });
    rig.change(MS, Rig::refresh);
    rig.play(rig.now);
    let details = rig.found().text("Details").unwrap();
    let sent = press_through(&mut rig, details.center(), |_| ());
    assert!(
        matches!(sent.as_slice(), [Message::Controls(Ctl::Details)]),
        "{sent:?}"
    );
    let sent = press_through(&mut rig, details.center(), |rig| {
        rig.install = None
    });
    let refresh = rig.found().text("refresh").unwrap();
    assert!((refresh.center_x() - details.center_x()).abs() < 20.0);
    assert!(sent.is_empty(), "{sent:?}");
}

#[test]
fn the_updates_card_shows_a_check_mark_only_after_a_good_check() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    let mark = rig
        .found()
        .text("deployed_code")
        .unwrap()
        .center();
    let desk = rig.sources.aur.clone();
    for (ready, total, aur, error, checking, wanted) in [
        (false, 0, false, None, false, "sync"),
        (false, 0, false, Some("offline"), false, "warning"),
        (false, 0, false, Some("offline"), true, "sync"),
        (true, 0, false, None, false, "check_circle"),
        (true, 0, false, None, true, "sync"),
        (true, 0, false, Some("offline"), false, "warning"),
        (
            true,
            3,
            false,
            Some("offline"),
            false,
            "deployed_code",
        ),
        (true, 3, false, None, true, "deployed_code"),
        (false, 0, true, None, false, "sync"),
        (false, 0, true, Some("offline"), false, "warning"),
        (true, 0, true, None, false, "deployed_code"),
        (true, 0, true, None, true, "sync"),
    ] {
        rig.change(MS, |rig| {
            rig.sources.aur = if aur { desk.clone() } else { Desk::default() };
            let updates = &mut rig.sources.system.updates;
            (updates.ready, updates.total) = (ready, total);
            updates.error = error.map(String::from);
            updates.checking = checking;
            rig.refresh();
        });
        rig.play(rig.now);
        let found = rig.found();
        assert_eq!(
            found
                .text("Checking for updates…")
                .is_some(),
            wanted == "sync"
        );
        let shown: Vec<_> = found
            .texts
            .iter()
            .filter(|(_, bounds)| bounds.contains(mark))
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            shown,
            [wanted],
            "ready {ready}, total {total}, aur {aur}, error {error:?}, checking {checking}"
        );
    }
}

#[test]
fn whatever_waits_has_one_button() {
    let _motion = motion::isolate(State::DEFAULT);
    for (official, aur) in [(12, 3), (12, 0), (0, 3)] {
        let mut rig = Rig::new(full());
        rig.change(MS, |rig| {
            let updates = &mut rig.sources.system.updates;
            (updates.total, updates.official, updates.aur) = (official + aur, official, aur);
            rig.refresh();
        });
        rig.play(rig.now);
        let found = rig.found();
        for old in ["Install", "Review", "refresh"] {
            assert!(
                found.text(old).is_none(),
                "{old} with {official} and {aur}"
            );
        }
        let button = found.text("Update").unwrap();
        over(&mut rig, button.center());
        rig.messages.clear();
        rig.events(&[press()]);
        rig.events(&[release()]);
        let sent = clicks(&mut rig);
        assert!(
            matches!(sent[..], [Message::Controls(Ctl::Update)]),
            "{sent:?}"
        );

        rig.change(MS, |rig| {
            rig.install = Some(View { ended: Some(rig.now), ..View::default() });
        });
        rig.play(rig.now);
        let found = rig.found();
        assert!(
            found
                .text("Checking for updates…")
                .is_some()
        );
        assert!(
            found.text("Update").is_some(),
            "the AUR packages wait also without a count"
        );
    }
}

#[test]
fn a_run_that_ended_offers_no_update_until_a_later_check_answered() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut sources = full();
    sources.aur = Desk::default();
    let mut rig = Rig::new(sources);
    let started = rig.now;
    let ended = started + Duration::from_secs(5);
    let answer = |rig: &mut Rig, started, left: u32, error: Option<&str>| {
        rig.change(MS, |rig| {
            let updates = &mut rig.sources.system.updates;
            updates.answered = Some(started);
            if error.is_none() {
                updates.counted = Some(started);
            }
            (updates.total, updates.official, updates.aur) = (left, left, 0);
            updates.error = error.map(String::from);
            rig.refresh();
        });
        rig.play(rig.now);
    };
    let run = |rig: &mut Rig, active: bool, ended| {
        rig.change(MS, |rig| {
            rig.install = Some(View { active, indeterminate: false, ended, ..View::default() });
        });
        rig.play(rig.now);
    };
    let shown = |rig: &mut Rig| {
        let found = rig.found();
        (
            found.text("Update").is_some(),
            found.text("12").is_some(),
            found
                .text("Checking for updates…")
                .is_some(),
        )
    };
    let known = (true, true, false);
    let unknown = (false, false, true);

    answer(&mut rig, started, 12, None);
    run(&mut rig, false, None);
    assert_eq!(shown(&mut rig), known, "no run in this session");

    run(&mut rig, true, None);
    let details = rig.found().text("Details").unwrap();
    over(&mut rig, details.center());
    run(&mut rig, false, Some(ended));
    assert_eq!(shown(&mut rig), unknown, "the run ended");
    rig.messages.clear();
    rig.events(&[press()]);
    rig.events(&[release()]);
    let sent = clicks(&mut rig);
    assert!(sent.is_empty(), "{sent:?}");

    answer(&mut rig, ended - MS, 12, None);
    assert_eq!(
        shown(&mut rig),
        unknown,
        "a check from before the end"
    );
    answer(&mut rig, ended, 12, Some("offline"));
    assert_eq!(
        shown(&mut rig),
        (false, false, false),
        "a failed check"
    );
    assert!(
        rig.found()
            .text("Update check failed")
            .is_some()
    );
    let refresh = rig.found().text("refresh").unwrap();
    over(&mut rig, refresh.center());
    rig.messages.clear();
    rig.events(&[press()]);
    rig.events(&[release()]);
    let sent = clicks(&mut rig);
    assert!(
        matches!(sent[..], [Message::Controls(Ctl::RefreshUpdates)]),
        "the check can be asked for again: {sent:?}"
    );
    answer(&mut rig, ended + MS, 12, None);
    assert_eq!(shown(&mut rig), known, "a good check");

    run(&mut rig, true, Some(ended));
    let ended = ended + Duration::from_secs(5);
    run(&mut rig, false, Some(ended));
    assert_eq!(shown(&mut rig), unknown, "the next run ended");
    answer(&mut rig, ended + MS, 3, None);
    assert_eq!(shown(&mut rig), (true, false, false));
    assert!(rig.found().text("3").is_some(), "what is left");

    // The check may answer before the shell sees the end.
    run(&mut rig, true, Some(ended));
    let ended = ended + Duration::from_secs(5);
    answer(&mut rig, ended + MS, 12, None);
    run(&mut rig, false, Some(ended));
    assert_eq!(shown(&mut rig), known, "the check was faster");
}

/// Replaces an entry in place, as an app does with a notification it updates.
fn replace(rig: &mut Rig, uid: &str, change: impl FnOnce(&mut Entry)) {
    let entry = rig
        .sources
        .notify
        .history
        .iter_mut()
        .find(|entry| entry.uid == uid)
        .unwrap();
    let mut new = (**entry).clone();
    change(&mut new);
    *entry = Arc::new(new);
    rig.refresh();
}

#[test]
fn an_entry_that_changes_keeps_the_focus_and_the_press_in_it() {
    let _motion = motion::isolate(State::DEFAULT);
    let changes: [fn(&mut Entry); 2] = [|entry| entry.actions.clear(), |entry| entry.body.clear()];
    for change in changes {
        let mut rig = Rig::new(full());
        rig.play(rig.now);
        let reply = rig
            .found()
            .text("arrow_upward")
            .unwrap();
        over(&mut rig, reply.center() - Vector::new(120.0, 0.0));
        rig.events(&[press(), release()]);
        assert!(rig.takes_text());
        rig.change(MS, |rig| replace(rig, "50-5", change));
        assert!(rig.takes_text(), "the reply lost its focus");
    }

    let mut rig = Rig::new(full());
    rig.change(MS, |rig| {
        replace(rig, "50-5", |entry| entry.body.clear())
    });
    rig.play(rig.now);
    let like = rig.found().text("Like").unwrap();
    over(&mut rig, like.center());
    rig.events(&[press()]);
    rig.change(MS, |rig| {
        replace(rig, "50-5", |entry| {
            entry.body = String::from("Look")
        });
    });
    let like = rig.found().text("Like").unwrap();
    over(&mut rig, like.center());
    rig.messages.clear();
    rig.events(&[release()]);
    let sent = clicks(&mut rig);
    assert!(
        matches!(
            sent.as_slice(),
            [Message::Notifications(Note::Entry(_, EntryMessage::Action(1)))]
        ),
        "{sent:?}"
    );

    let mut rig = Rig::new(full());
    rig.change(MS, |rig| {
        replace(rig, "20-2", |entry| {
            entry.body = "A long text. ".repeat(40)
        });
    });
    rig.play(rig.now);
    let more = rig.found().text("expand_more").unwrap();
    let sent = press_through(&mut rig, more.center(), |rig| {
        let picture = rig.all[0].image.clone();
        replace(rig, "20-2", |entry| entry.image = picture);
    });
    assert!(
        matches!(
            sent.as_slice(),
            [Message::Notifications(Note::Entry(_, EntryMessage::ToggleExpand))]
        ),
        "{sent:?}"
    );
}

#[test]
fn a_press_on_a_face_does_not_reach_the_next_one() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    let like = rig.found().text("Like").unwrap();
    over(&mut rig, like.center());
    rig.events(&[press()]);
    let mut next = entry(
        "60-6",
        "Chat",
        "Dora sent a photo",
        "Another one",
        0,
    );
    next.actions = vec![hub_common::action("default", "Open"), hub_common::action("other", "Like")];
    let start = rig.change(MS, |rig| {
        rig.sources
            .notify
            .history
            .insert(0, Arc::new(next));
        rig.refresh();
    });
    rig.messages.clear();
    rig.frame(start);
    let like = rig.found().text("Like").unwrap();
    over(&mut rig, like.center());
    rig.events(&[release()]);
    let sent = clicks(&mut rig);
    assert!(
        !sent
            .iter()
            .any(|message| matches!(message, Message::Notifications(Note::Entry(..)))),
        "{sent:?}"
    );
}

#[test]
fn what_leaves_takes_no_input() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    let like = rig.found().text("Like").unwrap();
    let start = rig.change(MS, |rig| rig.history(&[]));
    rig.play_until(start, 20 * MS);
    rig.cursor = mouse::Cursor::Available(like.center());
    rig.events(&[
        Event::Mouse(mouse::Event::CursorMoved { position: like.center() }),
        press(),
        release(),
    ]);
    assert!(rig.messages.is_empty(), "{:?}", rig.messages);

    let mut rig = Rig::new(full());
    rig.change(MS, |rig| rig.select("Library"));
    rig.play(rig.now);
    let send = rig
        .found()
        .text("arrow_forward")
        .unwrap();
    let start = rig.change(MS, |rig| rig.connect("Library", true));
    rig.play_until(start, 20 * MS);
    rig.cursor = mouse::Cursor::Available(send.center());
    rig.events(&[
        Event::Mouse(mouse::Event::CursorMoved { position: send.center() }),
        press(),
        release(),
    ]);
    assert!(
        !rig.messages
            .iter()
            .any(|message| matches!(message, Message::Connections(Conn::Submit))),
        "{:?}",
        rig.messages
    );
}

/// The service takes a dismissed group out one entry at a time.
#[test]
fn a_dismissed_group_leaves_in_one_piece() {
    let _motion = motion::isolate(State::DEFAULT);
    for open in [false, true] {
        let mut whole = Rig::new(full());
        let mut parts = Rig::new(full());
        for rig in [&mut whole, &mut parts] {
            if open {
                rig.change(MS, |rig| rig.toggle("Chat"));
                rig.play(rig.now);
            }
            rig.now = whole_second(rig.now);
            let key = rig
                .hub
                .notifications()
                .group_key("Chat")
                .unwrap();
            rig.send(Message::Notifications(Note::DismissGroup(key)));
        }
        parts.now = whole.now;
        whole.change(MS, |rig| rig.history(&["40-4", "20-2"]));
        parts.change(MS, |rig| {
            rig.history(&["40-4", "30-3", "20-2", "10-1"])
        });
        parts.change(Duration::ZERO, |rig| {
            rig.history(&["40-4", "20-2", "10-1"]);
        });
        for (rig, left) in [(&mut whole, false), (&mut parts, true)] {
            let start = rig.now;
            rig.play_until(start, 40 * MS);
            if left {
                rig.change(Duration::ZERO, |rig| {
                    rig.history(&["40-4", "20-2"])
                });
                rig.rebuild();
            }
        }
        assert!(whole.look() == parts.look(), "open: {open}");
        let start = parts.now;
        parts.play(start);
        parts.expire();
        parts.at_rest("a dismissed group");
        let names: Vec<_> = parts
            .hub
            .notifications()
            .groups()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["Power", "Mail"]);
    }
}

fn whole_second(now: Instant) -> Instant {
    now + Duration::from_secs(1)
}

#[test]
fn an_entry_that_was_not_dismissed_after_all_shows_again() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    let key = rig
        .hub
        .notifications()
        .group_key("Chat")
        .unwrap();
    rig.send(Message::Notifications(Note::DismissGroup(key)));
    rig.history(&["40-4", "30-3", "20-2", "10-1"]);
    assert_eq!(
        rig.hub
            .notifications()
            .group_key("Chat"),
        None
    );
    rig.hub.close();
    rig.open();
    let chat = rig
        .hub
        .notifications()
        .groups()
        .find(|(name, _)| *name == "Chat");
    assert_eq!(chat, Some(("Chat", 2)));
}

#[test]
fn an_opened_hub_shows_no_exit_of_what_went_while_it_was_closed() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.hub.close();
    rig.sources.notify.history.clear();
    rig.open();
    assert_eq!(rig.hub.next_exit(), None);
    rig.cache = user_interface::Cache::new();
    assert_eq!(rig.play(rig.now), Duration::ZERO);
    assert!(
        rig.found()
            .text("All caught up")
            .is_some()
    );
}

fn typed(text: &str) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Character(text.into()),
        modified_key: Key::Character(text.into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyA),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: Some(text.into()),
        repeat: false,
    })
}

#[tokio::test]
async fn a_new_field_has_the_focus_before_its_first_frame() {
    let _motion = motion::isolate(State::DEFAULT);
    let asks: [fn(&mut Rig) -> Task<Message>; 3] = [
        |rig| rig.send_task(network("Library")),
        |rig| rig.send_task(network("Neighbor")),
        |rig| {
            rig.sources.net.network.error = Some(NetError {
                interface: "wlan0".into(),
                ssid: "Studio".into(),
                reason: NetErrorReason::Activation(FailReason::NoSecrets),
            });
            rig.refresh_task()
        },
    ];
    let mut rig = Rig::new(full());
    for ask in asks {
        rig.now += MS;
        let start = rig.now;
        let task = clock::at(start, || ask(&mut rig));
        rig.operate(task);
        assert_eq!(rig.hub.password_len(), 0);
        rig.events(&[typed("q")]);
        deliver(&mut rig);
        assert_eq!(rig.hub.password_len(), 1, "it took the first key");
        // The field of the row before is still on its way out in the first of these frames.
        for at in [FRAME, EXIT / 2, 2 * ENTER] {
            // A frame reports the caret where the one before it left the field.
            rig.frame(start + at);
            let caret = rig
                .caret(start + at + MS)
                .expect("a caret");
            let send = rig
                .found()
                .text("arrow_forward")
                .unwrap();
            assert!(
                (caret.center_y() - send.center_y()).abs() < 2.0,
                "{at:?}: {caret:?} {send:?}"
            );
        }
        rig.expire();
    }
}

#[test]
fn a_leaving_field_forgets_its_text_and_its_focus() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.change(MS, |rig| rig.select("Library"));
    rig.play(rig.now);
    let field = rig
        .found()
        .text("arrow_forward")
        .unwrap();
    over(&mut rig, field.center() - Vector::new(80.0, 0.0));
    rig.events(&[press(), release()]);
    rig.messages.clear();
    rig.events(&[typed("q")]);
    assert!(
        matches!(rig.messages.as_slice(), [Message::Connections(Conn::Password(text))] if text.len() == 1),
        "{:?}",
        rig.messages
    );
    deliver(&mut rig);
    assert_eq!(rig.hub.password_len(), 1);

    // The list changes its order around the field, which keeps its focus.
    rig.change(MS, |rig| {
        rig.sources.net.network.wifi[0]
            .networks
            .insert(
                0,
                wifi(
                    "Bakery",
                    99,
                    deskshell_net::Security::Open,
                    false,
                    false,
                ),
            );
        rig.refresh();
    });
    rig.events(&[typed("z")]);
    assert!(
        matches!(rig.messages.as_slice(), [Message::Connections(Conn::Password(text))] if text.len() == 2),
        "{:?}",
        rig.messages
    );
    deliver(&mut rig);

    assert!(rig.takes_text());
    let start = rig.change(MS, |rig| rig.select("Neighbor"));
    assert_eq!(rig.hub.password_len(), 0);
    assert!(!rig.takes_text(), "the focus went with the field");
    rig.play_until(start, 20 * MS);
    rig.events(&[typed("c")]);
    assert!(rig.messages.is_empty(), "{:?}", rig.messages);
    assert!(!format!("{:?}", rig.hub).contains("qz"));
}

#[test]
fn a_sent_password_keeps_its_dots_while_the_field_leaves() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.change(MS, |rig| rig.select("Library"));
    rig.play(rig.now);
    let open = rig.found().networks();
    let password = |text: &str| Message::Connections(Conn::Password(Secret::new(text)));
    rig.change(MS, |rig| rig.send(password("letmein")));
    rig.play(rig.now);
    let said = |rig: &mut Rig, wanted: &str| {
        rig.look();
        rig.drawn()
            .texts
            .iter()
            .any(|(text, _)| text == wanted)
    };
    assert!(said(&mut rig, "•••••••"));
    let start = rig.change(MS, |rig| {
        rig.send(Message::Connections(Conn::Submit));
    });
    rig.play_until(start, EXIT / 2);
    assert!(said(&mut rig, "•••••••"));
    assert!(!said(&mut rig, "Password"));
    assert!(!format!("{:?}", rig.hub).contains('•'));
    rig.play(rig.now);
    rig.expire();
    rig.play(rig.now + MS);
    assert!(!said(&mut rig, "•••••••"));
    assert!(rig.found().networks() < open, "the row closed");
}

#[test]
fn the_field_moves_from_row_to_row() {
    let _motion = motion::isolate(State::DEFAULT);
    let mut rig = Rig::new(full());
    rig.change(MS, |rig| rig.select("Library"));
    rig.play(rig.now);
    let whole = rig.found().networks();
    let start = rig.change(MS, |rig| rig.select("Neighbor"));
    let mut heights = Vec::new();
    rig.frames(start, Duration::MAX, |_, found| {
        heights.push(found.networks());
    });
    let least = heights
        .iter()
        .copied()
        .fold(f32::MAX, f32::min);
    assert_eq!(heights.first(), Some(&whole));
    assert_eq!(heights.last(), Some(&whole));
    assert!(
        whole - least < 44.0,
        "one field at most is out: {heights:?}"
    );
}
