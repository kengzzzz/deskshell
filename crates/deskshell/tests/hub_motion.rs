//! The Hub's motions, driven frame by frame with made-up instants.

mod hub_common;

use std::borrow::Cow;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use deskshell::notification::Message as EntryMessage;
use deskshell::panel;
use deskshell::panel::hub::{
    CONTENT, ConnectionsMessage as Conn, Hub, Message, NotificationsMessage as Note, Sources, Tab,
};
use deskshell_net::{Adapter, ConnState, NetError, NetErrorReason};
use deskshell_notify::Entry;
use deskshell_system::PowerMode;
use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{self, ENTER, EXIT, QUICK, SHORT, State};
use deskshell_ui::presence::HOLD;
use deskshell_ui::{Theme, fonts};
use hub_common::{entry, full, now, wifi};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::operation::Scrollable;
use iced::advanced::widget::{Id, Operation};
use iced::advanced::{InputMethod, clipboard, mouse};
use iced::futures::StreamExt as _;
use iced::futures::executor::block_on;
use iced::keyboard::{self, Key};
use iced::window::{self, RedrawRequest};
use iced::{Color, Event, Pixels, Point, Rectangle, Size, Vector};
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

struct Rig {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    theme: Theme,
    panel: panel::Sources,
    sources: Sources,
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
            hub: Hub::default(),
            cursor: mouse::Cursor::Unavailable,
            now: Instant::now(),
            messages: Vec::new(),
        };
        let env = rig.panel.env(&rig.theme);
        let _ = rig
            .hub
            .open(&env, rig.sources.inputs(), &now());
        rig.play(rig.now);
        rig
    }

    fn refresh(&mut self) {
        let _ = self.hub.refresh(
            &self.theme,
            &self.panel.apps,
            self.sources.inputs(),
            &now(),
        );
    }

    fn send(&mut self, message: Message) {
        let env = self.panel.env(&self.theme);
        let _ = self.hub.update(
            message,
            &env,
            self.sources.inputs(),
            &mut Vec::new(),
        );
        self.hub.drain_effects();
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
        let env = self.panel.env(&self.theme);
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

    /// Whether something in the view takes text on the next frame.
    fn takes_text(&mut self) -> bool {
        let cursor = self.cursor;
        self.now += FRAME;
        let frame = Event::Window(window::Event::RedrawRequested(self.now));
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
            input_method != InputMethod::Disabled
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
        self.send(Message::Connections(Conn::Network {
            interface: String::from("wlan0"),
            ssid: ssid.to_owned(),
        }));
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
                rig.connect("Library", !on);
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
        // Hyprland cuts the blur off below a fifth, and the card is glass under all of it.
        let alpha = rig
            .look_on(Color::TRANSPARENT)
            .enumerate_pixels()
            .filter(|(x, y, _)| (30..1500).contains(x) && (30..590).contains(y))
            .map(|(.., pixel)| pixel.0[3])
            .min();
        assert!(alpha >= Some(0x7f), "{what}: {alpha:?}");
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
        // A release fades from the real time.
        rig.now = Instant::now();
        rig.events(&[release()]);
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

/// The timers a task holds, run to their end.
async fn timers(task: iced::Task<Message>) -> Vec<Instant> {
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
    let task = rig.hub.refresh(
        &rig.theme,
        &rig.panel.apps,
        rig.sources.inputs(),
        &now(),
    );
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
        let env = rig.panel.env(&rig.theme);
        rig.hub.update(
            Message::Notifications(Note::ToggleGroup(key)),
            &env,
            rig.sources.inputs(),
            &mut Vec::new(),
        )
    };
    let closed = toggle(&mut rig);
    let due = rig.hub.next_exit().unwrap();
    rig.sources.notify.history.pop();
    let mail = rig.hub.refresh(
        &rig.theme,
        &rig.panel.apps,
        rig.sources.inputs(),
        &now(),
    );
    assert!(
        timers(mail).await.is_empty(),
        "the first timer goes on"
    );
    assert_eq!(timers(closed).await, [due]);
    rig.expire();

    rig.sources.notify.history.pop();
    rig.sources.notify.history.pop();
    let power = rig.hub.refresh(
        &rig.theme,
        &rig.panel.apps,
        rig.sources.inputs(),
        &now(),
    );
    let due = rig.hub.next_exit().unwrap();
    assert_eq!(timers(power).await, [due]);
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
        .filter(|message| {
            !matches!(
                message,
                Message::Notifications(Note::Entry(_, EntryMessage::Hover(_)))
            )
        })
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
                .filter(|(text, bounds)| text == "close" && bounds.y > top)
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
    // The button moves away from under the pointer.
    let start = rig.change(MS, |rig| rig.history(&["20-2"]));
    rig.frame(start);
    assert_eq!(red(&mut rig), lit);
    rig.frame(start + QUICK / 2);
    let half = red(&mut rig);
    assert!(
        half.abs_diff(rest.midpoint(lit)) <= 1,
        "{rest} {half} {lit}"
    );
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
    let env = rig.panel.env(&rig.theme);
    let _ = rig
        .hub
        .open(&env, rig.sources.inputs(), &now());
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
    let env = rig.panel.env(&rig.theme);
    let _ = rig
        .hub
        .open(&env, rig.sources.inputs(), &now());
    assert_eq!(rig.hub.next_exit(), None);
    rig.cache = user_interface::Cache::new();
    assert_eq!(rig.play(rig.now), Duration::ZERO);
    assert!(
        rig.found()
            .text("All caught up")
            .is_some()
    );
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
    let typed = |text: &str| {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character(text.into()),
            modified_key: Key::Character(text.into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyA),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: Some(text.into()),
            repeat: false,
        })
    };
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
