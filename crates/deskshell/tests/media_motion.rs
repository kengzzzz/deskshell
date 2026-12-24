//! A track change in the media popover, driven frame by frame with made-up instants.

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use deskshell::panel::media::{self, Media, Message as MediaMessage};
use deskshell::panel::{self, Sources};
use deskshell_media::mpris::{Caps, PlaybackStatus, Player, Players, Position, Track};
use deskshell_ui::anim::clock;
use deskshell_ui::anim::motion::{self, ENTER, QUICK, TRAVEL};
use deskshell_ui::{Theme, fonts};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::{clipboard, mouse};
use iced::futures::executor::block_on;
use iced::window::{self, RedrawRequest};
use iced::{Color, Event, Pixels, Size};
use iced_test::runtime::user_interface::{self, UserInterface};
use image::{ImageFormat, Rgba, RgbaImage};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
/// How long the last cover waits for the next one.
const HOLD: Duration = Duration::from_millis(400);
/// Two blends of 8 bit colors differ by this much.
const ROUNDING: f32 = 4.0;
const SURFACE: Size = Size::new(480.0, 686.0);
const BACK: Color = Color::from_rgb8(0x3a, 0x4a, 0x6b);

const RED: [u8; 3] = [210, 40, 50];
const BLUE: [u8; 3] = [30, 90, 220];
const GREEN: [u8; 3] = [40, 190, 90];
const YELLOW: [u8; 3] = [230, 200, 40];

const LONG: &str = "A Much Longer Title That Needs All Of The Three Lines It Can Get \
                    Before The Last One Is Cut Off";

/// A part of the surface in pixels: left, top, right and bottom.
type Part = [u32; 4];
const ART: Part = [16, 58, 112, 154];
const TITLE: Part = [128, 66, 464, 91];
const ARTIST: Part = [128, 93, 464, 114];
const CHIP: Part = [128, 119, 464, 146];
const TEXTS: Part = [128, 58, 464, 154];
const BELOW: Part = [10, 156, 470, 284];

fn load_fonts() {
    static FONTS: Once = Once::new();
    FONTS.call_once(|| {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
    });
}

fn out_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/media-motion");
    fs::create_dir_all(&dir).expect("output dir");
    dir
}

/// A cover of one color. Each test has its own files, as tests run side by side.
fn cover(test: &str, color: [u8; 3]) -> String {
    let [r, g, b] = color;
    let path = out_dir().join(format!("{test}-{r}-{g}-{b}.png"));
    RgbaImage::from_pixel(8, 8, Rgba([r, g, b, 255]))
        .save_with_format(&path, ImageFormat::Png)
        .unwrap();
    format!("file://{}", path.display())
}

fn track(title: &str, artist: &str, art_url: &str) -> Track {
    Track {
        id: String::from("/org/mpris/track/1"),
        title: title.to_owned(),
        artist: artist.to_owned(),
        album: String::new(),
        art_url: art_url.to_owned(),
        length: Some(200_000_000),
        url: String::new(),
    }
}

fn player(name: &str, track: Track, now: Instant) -> Player {
    Player {
        bus_name: format!("org.mpris.MediaPlayer2.{name}"),
        identity: String::from("Music Player"),
        desktop_entry: String::new(),
        status: PlaybackStatus::Paused,
        track,
        can: Caps {
            control: true,
            play: true,
            pause: true,
            seek: true,
            go_next: true,
            go_previous: true,
        },
        position: Position { supported: true, micros: 30_000_000, read_at: now, rate: 1.0 },
    }
}

#[derive(Debug)]
struct Step {
    redraw: RedrawRequest,
    heights: Vec<f32>,
    others: usize,
}

struct Rig {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    theme: Theme,
    media: Media,
    players: Players,
    size: Size,
    /// The surface takes this size before the next frame, which diffs the same build again.
    resize: Option<Size>,
    built: Option<Instant>,
}

impl Rig {
    /// Opens the popover on `list` and draws it once.
    fn open(list: Vec<Player>, now: Instant) -> Self {
        let mut rig = Self::closed(list);
        let _ = rig.media.open(&rig.players);
        rig.load();
        rig.frame(now);
        rig
    }

    fn closed(list: Vec<Player>) -> Self {
        load_fonts();
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self {
            renderer,
            cache: user_interface::Cache::new(),
            theme: Theme::default(),
            media: Media::default(),
            players: Players { list, active: Some(0), playing_count: 0 },
            size: SURFACE,
            resize: None,
            built: None,
        }
    }

    /// Opened on this track long enough ago to be at rest.
    fn resting(track: Track, now: Instant) -> Self {
        Self::open(
            vec![player("one", track, now)],
            now - Duration::from_secs(1),
        )
    }

    fn send(&mut self, message: MediaMessage) {
        let _ = self
            .media
            .update(message, &self.players, &mut Vec::new());
    }

    /// Delivers the art that every player asked for.
    fn load(&mut self) {
        let urls: Vec<String> = self
            .players
            .list
            .iter()
            .map(|player| player.track.art_url.clone())
            .filter(|url| {
                matches!(
                    self.media.art(url),
                    Some(media::art::Slot::Loading)
                )
            })
            .collect();
        for url in urls {
            let result = media::art::load(&url);
            self.send(MediaMessage::ArtLoaded { url: Arc::from(url), result });
        }
    }

    /// The shell copies the players first and tells the panel in the next message, and every
    /// message rebuilds the view.
    fn change(&mut self, now: Instant, change: impl FnOnce(&mut Players)) {
        change(&mut self.players);
        self.build(now);
        self.send(MediaMessage::Changed);
        self.build(now);
    }

    fn play(&mut self, now: Instant, track: Track) {
        self.change(now, |players| players.list[0].track = track);
    }

    /// The next track with its art at once.
    fn next(&mut self, now: Instant, track: Track) {
        self.play(now, track);
        self.load();
        self.build(now);
    }

    fn arrive(&mut self, now: Instant) {
        self.load();
        self.build(now);
    }

    /// A frame comes without a rebuild in the shell. The view cannot be kept here, so a frame
    /// builds it as of the last rebuild, which leaves all the work of the frame to `update`.
    fn run(&mut self, now: Instant, event: Option<Event>) -> Step {
        let built = match (&event, self.built) {
            (Some(_), Some(built)) => built,
            _ => now,
        };
        self.built = Some(built);
        let sources = Sources::default();
        let env = sources.env(&self.theme);
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(built, || {
            UserInterface::build(
                self.media.view(&env, &self.players),
                self.size,
                cache,
                &mut self.renderer,
            )
        });
        if event.is_some()
            && let Some(size) = self.resize.take()
        {
            self.size = size;
            self.built = Some(now);
            ui = clock::at(now, || ui.relayout(size, &mut self.renderer));
        }
        let mut messages = Vec::new();
        let mut redraw = RedrawRequest::Wait;
        if let Some(event) = event {
            let (state, _) = ui.update(
                &[event],
                mouse::Cursor::Unavailable,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            let user_interface::State::Updated { redraw_request, .. } = state else {
                panic!("outdated");
            };
            redraw = redraw_request;
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                mouse::Cursor::Unavailable,
            );
        }
        self.cache = ui.into_cache();
        let count = messages.len();
        let heights: Vec<f32> = messages
            .into_iter()
            .filter_map(|message| match message {
                panel::Message::Media(MediaMessage::Measured(height)) => Some(height),
                _ => None,
            })
            .collect();
        Step { redraw, others: count - heights.len(), heights }
    }

    fn build(&mut self, now: Instant) {
        self.run(now, None);
    }

    fn frame(&mut self, now: Instant) -> Step {
        self.run(
            now,
            Some(Event::Window(window::Event::RedrawRequested(now))),
        )
    }

    fn picture(&mut self, now: Instant) -> RgbaImage {
        self.frame(now);
        self.pixels()
    }

    fn pixels(&mut self) -> RgbaImage {
        let size = Size::new(self.size.width as u32, self.size.height as u32);
        let rgba = self
            .renderer
            .screenshot(size, 1.0, BACK);
        RgbaImage::from_raw(size.width, size.height, rgba).expect("a full image")
    }
}

/// The popover opened on this track, as it looks at rest.
fn at_rest(track: Track) -> RgbaImage {
    let now = Instant::now();
    let mut rig = Rig::resting(track, now);
    rig.picture(now)
}

fn center(image: &RgbaImage, [left, top, right, bottom]: Part) -> [f32; 3] {
    let Rgba([r, g, b, _]) = *image.get_pixel(
        u32::midpoint(left, right),
        u32::midpoint(top, bottom),
    );
    [r, g, b].map(f32::from)
}

/// How far the color of the cover is from `from` to `to`, which must be on the line between them.
fn mix(image: &RgbaImage, from: [u8; 3], to: [u8; 3]) -> f32 {
    let (at, from, to) = (
        center(image, ART),
        from.map(f32::from),
        to.map(f32::from),
    );
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let way = sub(to, from);
    let part = dot(sub(at, from), way) / dot(way, way);
    for i in 0..3 {
        let expected = from[i] + part * way[i];
        assert!(
            (at[i] - expected).abs() <= 2.5,
            "{at:?} is no mix of {from:?} and {to:?}"
        );
    }
    part
}

fn pixels(part: Part) -> impl Iterator<Item = (u32, u32)> {
    let [left, top, right, bottom] = part;
    (top..bottom).flat_map(move |y| (left..right).map(move |x| (x, y)))
}

/// The opacity of what `rest` shows in this part, with what remains when that is taken out.
fn opacity(image: &RgbaImage, rest: &RgbaImage, part: Part) -> (f32, f32) {
    // Nothing is ever drawn between the art and the texts.
    let card = f32::from(rest.get_pixel(120, 100).0[1]);
    let ink = |image: &RgbaImage, x, y| f32::from(image.get_pixel(x, y).0[1]) - card;
    let (mut top, mut bottom) = (0.0, 0.0);
    for (x, y) in pixels(part) {
        let full = ink(rest, x, y);
        top += full * ink(image, x, y);
        bottom += full * full;
    }
    let part_shown = top / bottom;
    let most = pixels(part)
        .map(|(x, y)| (ink(image, x, y) - part_shown * ink(rest, x, y)).abs())
        .fold(0.0, f32::max);
    (part_shown, most)
}

/// The opacity of the old and the new line, of which only one may be there.
fn through(image: &RgbaImage, old: &RgbaImage, new: &RgbaImage, part: Part) -> (f32, f32) {
    for (rest, is_old) in [(old, true), (new, false)] {
        let (shown, other) = opacity(image, rest, part);
        if other <= ROUNDING {
            return if is_old { (shown, 0.0) } else { (0.0, shown) };
        }
    }
    panic!("neither the old nor the new line alone");
}

fn same(a: &RgbaImage, b: &RgbaImage, part: Part) -> bool {
    pixels(part).all(|(x, y)| a.get_pixel(x, y) == b.get_pixel(x, y))
}

#[track_caller]
fn near(value: f32, expected: f32) {
    assert!(
        (value - expected).abs() < 0.02,
        "{value} is not {expected}"
    );
}

fn first(test: &str) -> Track {
    track(
        "Evening Drive",
        "Sample Artist",
        &cover(test, RED),
    )
}

fn second(test: &str) -> Track {
    track(
        "Morning Coffee",
        "Another Band",
        &cover(test, BLUE),
    )
}

fn third(test: &str) -> Track {
    track(
        "Night Ferry",
        "Third Quartet",
        &cover(test, GREEN),
    )
}

#[test]
fn art_crossfades_and_texts_fade_through() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "through";
    let (old, new) = (at_rest(first(test)), at_rest(second(test)));
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    assert_eq!(rig.frame(start).redraw, RedrawRequest::Wait);
    assert!(same(&rig.pixels(), &old, [0, 0, 480, 686]));

    rig.next(start, second(test));
    let before = |at: Duration| (1.0 - at.as_secs_f32() / QUICK.as_secs_f32()).max(0.0);
    let after = |at: Duration| {
        let length = (TRAVEL - QUICK).as_secs_f32();
        (at.saturating_sub(QUICK).as_secs_f32() / length).min(1.0)
    };
    for ms in [0, 20, 45, 70, 90, 110, 155, 200] {
        let at = ms * MS;
        let step = rig.frame(start + at);
        assert_eq!(step.redraw, RedrawRequest::NextFrame, "{ms} ms");
        assert_eq!(
            step.heights.len() + step.others,
            0,
            "no message at {ms} ms"
        );
        let image = rig.pixels();
        near(
            mix(&image, RED, BLUE),
            at.as_secs_f32() / TRAVEL.as_secs_f32(),
        );
        for part in [TITLE, ARTIST] {
            let (gone, come) = through(&image, &old, &new, part);
            near(gone, before(at));
            near(come, after(at));
        }
        assert!(
            same(&image, &old, CHIP),
            "the player's name did not change"
        );
        assert!(same(&image, &old, BELOW), "nor what is below");
    }
    let step = rig.frame(start + TRAVEL);
    assert_eq!(step.redraw, RedrawRequest::Wait, "the last frame");
    assert!(same(&rig.pixels(), &new, [0, 0, 480, 686]));
}

#[test]
fn no_frame_sends_a_message() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "messages";
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.next(start, second(test));
    let mut frames = 0;
    let mut now = start;
    loop {
        let step = rig.frame(now);
        assert_eq!((step.heights.len(), step.others), (0, 0));
        frames += 1;
        assert!(frames < 100, "never rests");
        if step.redraw == RedrawRequest::Wait {
            break;
        }
        now += FRAME;
    }
    assert!((53..=55).contains(&frames), "{frames} frames");
}

#[test]
fn the_motion_scale_stretches_the_fades_and_not_the_wait() {
    let test = "scale";
    let new = at_rest(second(test));
    let _motion = motion::isolate(motion::State { scale: 2.0, on: true });
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.next(start, second(test));
    let image = rig.picture(start + TRAVEL);
    near(mix(&image, RED, BLUE), 0.5);
    let (shown, _) = opacity(&image, &new, TITLE);
    near(shown, 40.0 / 260.0);
    rig.frame(start + 2 * TRAVEL);
    assert!(same(&rig.pixels(), &new, [0, 0, 480, 686]));
    let start = start + Duration::from_secs(1);
    rig.play(
        start,
        Track { art_url: String::new(), ..third(test) },
    );
    assert_eq!(
        rig.frame(start + 300 * MS).redraw,
        RedrawRequest::NextFrame
    );
    assert_eq!(
        rig.frame(start + 399 * MS).redraw,
        RedrawRequest::NextFrame,
        "the texts still fade"
    );
    near(mix(&rig.pixels(), BLUE, GREEN), 0.0);
    rig.frame(start + HOLD + TRAVEL);
    assert!(!same(&rig.pixels(), &new, ART));
}

#[test]
fn late_art_fades_in_once() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "late";
    let old = at_rest(first(test));
    let new = at_rest(second(test));
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    // The title comes alone, then the art's URL, then its picture.
    rig.play(
        start,
        Track { art_url: String::new(), ..second(test) },
    );
    for ms in [0, 60, 120] {
        let image = rig.picture(start + ms * MS);
        near(mix(&image, RED, BLUE), 0.0);
    }
    rig.play(start + 130 * MS, second(test));
    near(
        mix(&rig.picture(start + 170 * MS), RED, BLUE),
        0.0,
    );
    let come = start + 180 * MS;
    rig.arrive(come);
    let image = rig.picture(come);
    near(mix(&image, RED, BLUE), 0.0);
    let (gone, shown) = through(&image, &old, &new, TITLE);
    near(gone, 0.0);
    near(shown, 90.0 / 130.0);
    for ms in [55, 110, 165] {
        let part = ms as f32 / 220.0;
        near(mix(&rig.picture(come + ms * MS), RED, BLUE), part);
    }
    assert_eq!(
        rig.frame(come + TRAVEL).redraw,
        RedrawRequest::Wait
    );
    assert!(same(&rig.pixels(), &new, [0, 0, 480, 686]));
}

#[test]
fn art_that_loads_twice_fades_in_once() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "twice";
    let start = Instant::now();
    // The track starts while the popover is closed, and the popover opens before its art is
    // there. The open starts the load again and the first one still delivers.
    let open = || {
        let mut rig = Rig::closed(vec![player("one", first(test), start)]);
        for load in [Media::prewarm, Media::open] {
            let _ = load(&mut rig.media, &rig.players);
            assert!(matches!(
                rig.media.art(&first(test).art_url),
                Some(media::art::Slot::Loading)
            ));
        }
        rig.frame(start);
        rig
    };
    let arrive = |rig: &mut Rig, now| {
        let url = first(test).art_url;
        let result = media::art::load(&url);
        rig.send(MediaMessage::ArtLoaded { url: Arc::from(url), result });
        rig.build(now);
    };
    let come = start + ENTER;
    for later in [TRAVEL / 2, 2 * TRAVEL] {
        let (mut once, mut twice) = (open(), open());
        arrive(&mut once, come);
        arrive(&mut twice, come);
        for ms in (0..700).step_by(10) {
            let now = come + ms * MS;
            if now == come + later {
                once.build(now);
                arrive(&mut twice, now);
            }
            assert_eq!(
                twice.frame(now).redraw,
                once.frame(now).redraw,
                "{ms} ms"
            );
            assert!(
                same(&twice.pixels(), &once.pixels(), [0, 0, 480, 686]),
                "{ms} ms, the second after {later:?}"
            );
        }
        assert!(same(
            &twice.pixels(),
            &at_rest(first(test)),
            [0, 0, 480, 686]
        ));
    }
}

#[test]
fn a_cover_waits_only_so_long_for_the_next() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "hold";
    let bare = Track { art_url: String::new(), ..second(test) };
    let none = at_rest(bare.clone());
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.play(start, bare.clone());
    // Another change on the way does not make it wait anew.
    rig.play(
        start + 250 * MS,
        Track { title: String::from("Other"), ..bare.clone() },
    );
    rig.play(start + 251 * MS, bare);
    rig.frame(start + 252 * MS);
    let quiet = start + 490 * MS;
    let step = rig.frame(start + 390 * MS);
    assert_eq!(step.redraw, RedrawRequest::At(start + HOLD));
    near(mix(&rig.pixels(), RED, GREEN), 0.0);

    let half = start + HOLD + TRAVEL / 2;
    let image = rig.picture(half);
    assert!(quiet < half);
    let plate = center(&none, [20, 62, 40, 82]);
    let red = RED.map(f32::from);
    let corner = center(&image, [20, 62, 40, 82]);
    for i in 0..3 {
        near(
            corner[i] / 255.0,
            f32::midpoint(red[i], plate[i]) / 255.0,
        );
    }
    let end = start + HOLD + TRAVEL;
    rig.frame(end);
    assert!(same(&rig.pixels(), &none, ART));

    // Then the art comes after all.
    let come = start + Duration::from_secs(2);
    rig.next(come, second(test));
    assert!(
        same(&rig.picture(come), &none, ART),
        "from the note"
    );
    let image = rig.picture(come + TRAVEL / 2);
    let corner = center(&image, [20, 62, 40, 82]);
    let blue = BLUE.map(f32::from);
    for i in 0..3 {
        near(
            corner[i] / 255.0,
            f32::midpoint(blue[i], plate[i]) / 255.0,
        );
    }
    rig.frame(come + TRAVEL);
    assert!(same(
        &rig.pixels(),
        &at_rest(second(test)),
        [0, 0, 480, 686]
    ));
}

#[test]
fn the_wait_for_art_sleeps() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "sleep";
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.play(
        start,
        Track { art_url: String::new(), ..second(test) },
    );
    rig.frame(start);
    assert_eq!(
        rig.frame(start + 300 * MS).redraw,
        RedrawRequest::At(start + HOLD),
        "one frame at the end of the wait"
    );
}

#[test]
fn art_that_fails_does_not_wait() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "fails";
    let bad = Track { art_url: String::from("file:///nowhere/a.png"), ..second(test) };
    let none = at_rest(bad.clone());
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.next(start, bad);
    rig.frame(start + TRAVEL);
    assert!(same(&rig.pixels(), &none, [0, 0, 480, 686]));
}

#[test]
fn a_title_that_keeps_changing_stays_readable() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "ticker";
    let titled = |n| Track { title: format!("Evening Drive {n:02}"), ..first(test) };
    let rests: Vec<RgbaImage> = (0..=20)
        .map(|n| at_rest(titled(n)))
        .collect();
    let start = Instant::now();
    let mut rig = Rig::resting(titled(0), start);
    rig.frame(start);
    for ms in (0..1_000).step_by(10) {
        let now = start + ms * MS;
        let title = ms / 50 + 1;
        if ms % 50 == 0 {
            rig.play(now, titled(title));
        }
        let image = rig.picture(now);
        let (title, alone) = if ms < 90 {
            (0, 1.0 - ms as f32 / 90.0)
        } else {
            (title, ((ms - 90) as f32 / 130.0).min(1.0))
        };
        let (shown, other) = opacity(&image, &rests[title as usize], TITLE);
        assert!(
            shown > alone - 0.02,
            "{shown} at {ms} ms, the first change alone shows {alone}"
        );
        assert!(
            other <= ROUNDING,
            "{ms} ms: only title {title}, {other}"
        );
        assert!(same(&image, &rests[0], ARTIST) && same(&image, &rests[0], CHIP));
    }
    let end = start + Duration::from_secs(1);
    assert_eq!(rig.frame(end).redraw, RedrawRequest::Wait);
    assert!(same(&rig.pixels(), &rests[20], [0, 0, 480, 686]));

    // The next one after a pause fades through as the first did.
    let start = start + 950 * MS + TRAVEL;
    rig.play(start, titled(1));
    let (shown, _) = opacity(&rig.picture(start + QUICK / 2), &rests[20], TITLE);
    near(shown, 0.5);
    let half = rig.picture(start + QUICK + (TRAVEL - QUICK) / 2);
    near(opacity(&half, &rests[1], TITLE).0, 0.5);
}

#[test]
fn lines_that_move_in_a_quick_second_step_do_not_overlap() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "steps";
    let titled = |title: &str| Track { title: title.to_owned(), ..second(test) };
    let without_artist = |title: &str| Track { artist: String::new(), ..titled(title) };
    // The second step, and where its title ends.
    let steps = [
        (titled(LONG), 126),
        (without_artist("Morning Coffee"), 104),
        (without_artist("Night Ferry"), 104),
        (
            Track { artist: String::from("Third Quartet"), ..titled("Morning Coffee") },
            92,
        ),
    ];
    for (next, bottom) in steps {
        let rest = at_rest(next.clone());
        let title = [128, 58, 464, bottom];
        let others = [128, bottom, 464, 180];
        for ms in [90, 110, 155, 215] {
            let start = Instant::now();
            let mut rig = Rig::resting(titled("Evening Drive"), start);
            rig.frame(start);
            rig.play(start, titled("Morning Coffee"));
            rig.frame(start);
            rig.frame(start + (ms - 1) * MS);
            rig.play(start + ms * MS, next.clone());
            for at in ms..ms + 110 {
                let step = rig.frame(start + at * MS);
                let image = rig.pixels();
                let (shown, other) = opacity(&image, &rest, title);
                near(shown, ((at - 90) as f32 / 130.0).min(1.0));
                assert!(
                    other <= ROUNDING,
                    "{:?}, {at} ms after {ms}: only the title, {other}",
                    next.title
                );
                assert!(
                    same(&image, &rest, others),
                    "{:?}, {at} ms after {ms}: the other lines are in place",
                    next.title
                );
                assert_eq!(step.redraw == RedrawRequest::Wait, at >= 220);
            }
        }
    }
}

#[test]
fn texts_that_come_back_do_not_blink() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "blink";
    let old = at_rest(first(test));
    // Without the player, as half a text on half a plate is no half of both.
    const LINES: Part = [128, 58, 464, 116];
    // The last two move the lines too.
    for (title, artist) in
        [("Morning Coffee", "Another Band"), (LONG, "Another Band"), ("Morning Coffee", "")]
    {
        let other = track(title, artist, &first(test).art_url);
        for back in [0, 1, 60, 80] {
            let start = Instant::now();
            let mut rig = Rig::resting(first(test), start);
            rig.frame(start);
            rig.play(start, other.clone());
            let mut last = 1.0;
            for ms in (0..back).step_by(10) {
                let image = rig.picture(start + ms * MS);
                last = 1.0 - ms as f32 / 90.0;
                near(opacity(&image, &old, LINES).0, last);
            }
            // It takes the part of the way in that is left.
            let turn = start + back * MS;
            let left = 130.0 * (1.0 - last);
            rig.play(turn, first(test));
            for ms in (0..200).step_by(10) {
                let step = rig.frame(turn + ms * MS);
                let (shown, other) = opacity(&rig.pixels(), &old, LINES);
                near(shown, (last + ms as f32 / 130.0).min(1.0));
                assert!(other <= ROUNDING, "only the first texts, {other}");
                assert_eq!(
                    step.redraw == RedrawRequest::Wait,
                    ms as f32 >= left,
                    "{title:?} by {artist:?}, back at {back} ms, {ms} ms later"
                );
            }
            assert!(same(&rig.pixels(), &old, [0, 0, 480, 686]));
        }
    }
}

#[test]
fn a_second_track_starts_from_the_picture_on_screen() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "again";
    let (old, last) = (at_rest(first(test)), at_rest(third(test)));
    // While the first title fades out, while the second fades in, and at the turn.
    for ms in [45_u32, 90, 155] {
        let start = Instant::now();
        let mut rig = Rig::resting(first(test), start);
        rig.frame(start);
        rig.next(start, second(test));
        let turn = start + ms * MS;
        let before = rig.picture(turn);
        rig.next(turn, third(test));
        let at_once = rig.picture(turn);
        assert!(
            same(&at_once, &before, ART) && same(&at_once, &before, BELOW),
            "{ms} ms: nothing jumps"
        );
        // The third title comes in where the second would have, and takes the opacity it had.
        for at in [ms, 60, 80, 90, 110, 155, 185, 215]
            .into_iter()
            .filter(|at| *at >= ms)
        {
            let image = rig.picture(start + at * MS);
            for part in [TITLE, ARTIST] {
                let (gone, come) = through(&image, &old, &last, part);
                near(gone, (1.0 - at as f32 / 90.0).max(0.0));
                near(come, (at as f32 - 90.0).max(0.0) / 130.0);
            }
        }
        let step = rig.frame(turn + TRAVEL);
        assert_eq!(step.redraw, RedrawRequest::Wait, "{ms} ms");
        assert!(same(&rig.pixels(), &last, [0, 0, 480, 686]));
    }
}

#[test]
fn the_art_under_a_second_fade_keeps_its_share() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "share";
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.next(start, second(test));
    let turn = start + TRAVEL / 2;
    let middle = center(&rig.picture(turn), ART);
    rig.next(turn, third(test));
    let middle = middle.map(|channel| channel.round() as u8);
    for part in [0.0, 0.25, 0.5, 0.75] {
        let image = rig.picture(turn + TRAVEL.mul_f32(part));
        near(mix(&image, middle, GREEN), part);
    }
}

#[test]
fn tracks_skipped_between_two_frames_never_show() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "skips";
    let fourth = || track("Last Train", "Fourth Choir", &cover(test, YELLOW));
    let (old, new) = (at_rest(first(test)), at_rest(fourth()));
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.next(start, second(test));
    rig.next(start + MS, third(test));
    rig.next(start + 2 * MS, fourth());
    let mut now = start + 2 * MS;
    loop {
        let step = rig.frame(now);
        let image = rig.pixels();
        mix(&image, RED, YELLOW);
        for part in [TITLE, ARTIST] {
            through(&image, &old, &new, part);
        }
        if step.redraw == RedrawRequest::Wait {
            break;
        }
        assert!(now < start + 10 * TRAVEL, "never rests");
        now += 5 * FRAME;
    }
    assert!(
        now <= start + 2 * MS + TRAVEL + 5 * FRAME,
        "no queue"
    );
    assert!(same(&rig.pixels(), &new, [0, 0, 480, 686]));
}

#[test]
fn motion_off_jumps_in_one_frame() {
    let test = "off";
    for off in [motion::State { scale: 0.0, on: true }, motion::State { scale: 1.0, on: false }] {
        let _motion = motion::isolate(off);
        let start = Instant::now();
        let mut rig = Rig::resting(first(test), start);
        rig.frame(start);
        rig.next(start, second(test));
        let step = rig.frame(start);
        assert_eq!(step.redraw, RedrawRequest::Wait);
        assert!(same(
            &rig.pixels(),
            &at_rest(second(test)),
            [0, 0, 480, 686]
        ));
        let bare = Track { art_url: String::new(), ..third(test) };
        let none = at_rest(bare.clone());
        let change = start + MS;
        rig.play(change, bare);
        let step = rig.frame(change);
        assert_eq!(
            step.redraw,
            RedrawRequest::At(change + HOLD),
            "only the cover waits, for art that may come"
        );
        assert!(same(&rig.pixels(), &none, TEXTS));
        near(mix(&rig.pixels(), BLUE, GREEN), 0.0);
        let step = rig.frame(change + HOLD);
        assert_eq!(step.redraw, RedrawRequest::Wait);
        assert!(same(&rig.pixels(), &none, [0, 0, 480, 686]));
    }
}

#[test]
fn late_art_takes_the_place_of_the_cover_with_motion_off() {
    let test = "off-late";
    for off in [motion::State { scale: 0.0, on: true }, motion::State { scale: 1.0, on: false }] {
        let _motion = motion::isolate(off);
        let (old, new) = (at_rest(first(test)), at_rest(second(test)));
        let start = Instant::now();
        let mut rig = Rig::resting(first(test), start);
        rig.frame(start);
        rig.play(start, second(test));
        for ms in [0, 60, 120] {
            let step = rig.frame(start + ms * MS);
            assert_eq!(step.redraw, RedrawRequest::At(start + HOLD));
            assert!(
                same(&rig.pixels(), &old, ART),
                "no note between the covers, {ms} ms"
            );
            assert!(same(&rig.pixels(), &new, TEXTS));
        }
        rig.arrive(start + 130 * MS);
        for ms in [130, 390, 410, 700] {
            let step = rig.frame(start + ms * MS);
            assert_eq!(step.redraw, RedrawRequest::Wait, "{ms} ms");
            assert!(same(&rig.pixels(), &new, [0, 0, 480, 686]));
        }
    }
}

#[test]
fn a_change_of_the_motion_settings_ends_the_fade() {
    let test = "settings";
    let late = Track { art_url: String::new(), ..second(test) };
    for (next, state) in [
        (
            second(test),
            motion::State { scale: 0.0, on: true },
        ),
        (
            second(test),
            motion::State { scale: 1.0, on: false },
        ),
        (
            second(test),
            motion::State { scale: 3.0, on: true },
        ),
        (
            late.clone(),
            motion::State { scale: 3.0, on: true },
        ),
        (late, motion::State { scale: 0.0, on: true }),
    ] {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let new = at_rest(next.clone());
        let start = Instant::now();
        let mut rig = Rig::resting(first(test), start);
        rig.frame(start);
        rig.next(start, next);
        rig.frame(start + 60 * MS);
        assert!(!same(&rig.pixels(), &new, ART));
        assert!(!same(&rig.pixels(), &new, TEXTS));
        motion::set_scale(state.scale);
        motion::set_on(state.on);
        let step = rig.frame(start + 61 * MS);
        assert_eq!(step.redraw, RedrawRequest::Wait, "{state:?}");
        assert!(
            same(&rig.pixels(), &new, [0, 0, 480, 686]),
            "{state:?}"
        );
    }
}

#[test]
fn a_surface_without_frames_shows_the_end() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "covered";
    let bare = Track { art_url: String::new(), ..third(test) };
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    rig.next(start + 5 * FRAME, second(test));
    let back = start + Duration::from_secs(1);
    let step = rig.frame(back);
    assert_eq!(step.redraw, RedrawRequest::Wait);
    assert!(same(
        &rig.pixels(),
        &at_rest(second(test)),
        [0, 0, 480, 686]
    ));

    // The wait for art ends without a frame too, and other messages rebuild the view meanwhile.
    rig.play(back, bare.clone());
    rig.build(back + HOLD / 2);
    rig.build(back + HOLD + TRAVEL / 2);
    let step = rig.frame(back + Duration::from_secs(1));
    assert_eq!(step.redraw, RedrawRequest::Wait);
    assert!(same(
        &rig.pixels(),
        &at_rest(bare),
        [0, 0, 480, 686]
    ));
}

#[test]
fn a_change_of_the_height_lays_out_once_and_moves_nothing() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "height";
    let short = || first(test);
    let long = || track(LONG, "Another Band", &cover(test, BLUE));
    for (from, to, grows) in [(short(), long(), true), (long(), short(), false)] {
        let (from_art, to_art) = if grows { (RED, BLUE) } else { (BLUE, RED) };
        let (old, new) = (at_rest(from.clone()), at_rest(to.clone()));
        let start = Instant::now();
        let mut rig = Rig::resting(from, start);
        rig.frame(start);
        rig.next(start, to);
        // The texts end at 154 or 179, and the seek bar starts 10 px below.
        let below = if grows { [10, 184, 470, 300] } else { [10, 160, 470, 280] };
        for ms in (0..220).step_by(10) {
            let at = ms * MS;
            let step = rig.frame(start + at);
            assert_eq!(
                (step.heights.len(), step.others),
                (usize::from(ms == 0), 0),
                "one height, at once"
            );
            // The surface follows a little later.
            if ms == 20 {
                rig.size.height = if grows { 315.0 } else { 290.0 };
            }
            let image = rig.pixels();
            near(mix(&image, from_art, to_art), ms as f32 / 220.0);
            assert!(same(&image, &new, below), "{ms} ms");
            if at < QUICK {
                // The old lines stay where they were.
                let part = if grows { TEXTS } else { [128, 58, 464, 153] };
                let (shown, other) = opacity(&image, &old, part);
                near(shown, 1.0 - ms as f32 / 90.0);
                assert!(
                    other <= ROUNDING,
                    "{ms} ms: only the old lines, {other}"
                );
            } else {
                let part = if grows { [128, 58, 464, 179] } else { TEXTS };
                let (shown, other) = opacity(&image, &new, part);
                near(shown, (ms - 90) as f32 / 130.0);
                assert!(
                    other <= ROUNDING,
                    "{ms} ms: only the new lines, {other}"
                );
            }
        }
        assert_eq!(
            rig.frame(start + TRAVEL).redraw,
            RedrawRequest::Wait
        );
        let end = rig.size.height as u32;
        assert!(same(&rig.pixels(), &new, [0, 0, 480, end - 30]));
    }
}

/// Two popovers change to `next`, and the surface of one of them is resized on the way.
#[track_caller]
fn a_resize_changes_nothing(test: &str, next: &Track, part: Part) {
    let start = Instant::now();
    let changed = || {
        let mut rig = Rig::resting(first(test), start);
        rig.frame(start);
        rig.next(start, next.clone());
        rig
    };
    let (mut still, mut resized) = (changed(), changed());
    for ms in (0..700).step_by(10) {
        if [0, 40, 50, 130, 200, 390, 500].contains(&ms) {
            let height = SURFACE.height - ms as f32 / 10.0;
            resized.resize = Some(Size { height, ..SURFACE });
        }
        let now = start + ms * MS;
        assert_eq!(
            resized.frame(now).redraw,
            still.frame(now).redraw,
            "{ms} ms"
        );
        assert!(
            same(&resized.pixels(), &still.pixels(), part),
            "{ms} ms"
        );
    }
    assert!(same(
        &still.pixels(),
        &at_rest(next.clone()),
        part
    ));
}

#[test]
fn the_crossfade_goes_on_through_a_resize() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "resize-art";
    let next = second(test);
    a_resize_changes_nothing(test, &next, ART);
    let bare = Track { art_url: String::new(), ..next };
    a_resize_changes_nothing(test, &bare, ART);
}

#[test]
fn the_texts_go_on_through_a_resize() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "resize-texts";
    a_resize_changes_nothing(test, &second(test), TEXTS);
}

#[test]
fn a_fade_outlives_a_track_without_a_length() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "length";
    let start = Instant::now();
    let mut rig = Rig::resting(first(test), start);
    rig.frame(start);
    // A browser sends the title first and the length and art later.
    rig.play(
        start,
        Track { length: None, art_url: String::new(), ..second(test) },
    );
    near(mix(&rig.picture(start + 40 * MS), RED, BLUE), 0.0);
    let come = start + 60 * MS;
    rig.next(come, second(test));
    near(mix(&rig.picture(come + 110 * MS), RED, BLUE), 0.5);
    let image = rig.picture(start + 155 * MS);
    let (shown, other) = opacity(&image, &at_rest(second(test)), TITLE);
    near(shown, 0.5);
    assert!(other <= ROUNDING, "{other}");
}

#[test]
fn what_an_opening_popover_shows_first_does_not_fade() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "open";
    let new = at_rest(first(test));
    let start = Instant::now();
    let mut rig = Rig::closed(vec![player("one", first(test), start)]);
    let _ = rig.media.open(&rig.players);
    let step = rig.frame(start);
    assert_eq!(step.redraw, RedrawRequest::Wait);
    // Its art is read while the popover arrives.
    let come = start + 40 * MS;
    rig.arrive(come);
    assert_eq!(rig.frame(come).redraw, RedrawRequest::Wait);
    assert!(same(&rig.pixels(), &new, [0, 0, 480, 686]));

    // Art from the network comes later than that.
    let mut rig = Rig::closed(vec![player("one", first(test), start)]);
    let _ = rig.media.open(&rig.players);
    rig.frame(start);
    let come = start + ENTER;
    rig.arrive(come);
    assert_eq!(rig.frame(come).redraw, RedrawRequest::NextFrame);
    assert!(!same(&rig.pixels(), &new, ART));
    rig.frame(come + TRAVEL);
    assert!(same(&rig.pixels(), &new, [0, 0, 480, 686]));
}

#[test]
fn another_player_fades_in_the_card_and_cuts_in_the_list() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "players";
    let start = Instant::now();
    let two = vec![
        player("one", first(test), start),
        Player { identity: String::from("Web Browser"), ..player("two", second(test), start) },
    ];
    let mut rig = Rig::open(two, start - Duration::from_secs(1));
    let old = rig.picture(start);
    rig.change(start, |players| players.active = Some(1));
    let half = rig.picture(start + QUICK / 2);
    // Half a text on half a plate is a little more than half of both.
    let (shown, _) = opacity(&half, &old, CHIP);
    assert!(
        (0.5..0.55).contains(&shown),
        "the name of the player fades too, {shown}"
    );
    near(
        mix(&rig.picture(start + TRAVEL / 2), RED, BLUE),
        0.5,
    );
    let new = rig.picture(start + TRAVEL);

    // A player without art keeps no cover of another one.
    let bare = Track { art_url: String::new(), ..third(test) };
    let start = start + Duration::from_secs(1);
    rig.change(start, |players| players.list[0].track = bare);
    rig.picture(start + Duration::from_secs(1));
    let start = start + Duration::from_secs(2);
    rig.change(start, |players| players.active = Some(0));
    assert_eq!(
        rig.frame(start + TRAVEL).redraw,
        RedrawRequest::Wait,
        "no wait"
    );
    assert!(!same(&rig.pixels(), &new, ART));

    // The first player goes, and the second one's row takes its place.
    let row = [20, 300, 400, 366];
    let start = start + Duration::from_secs(1);
    rig.change(start, |players| {
        players.list.swap(0, 1);
        players.active = Some(1);
    });
    let at_once = rig.picture(start);
    assert!(same(&at_once, &rig.picture(start + TRAVEL), row));
}

#[test]
fn a_track_change_fades_in_its_row_too() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let test = "row";
    let start = Instant::now();
    let list = |track| vec![player("one", track, start), player("two", third(test), start)];
    let mut rig = Rig::open(list(first(test)), start - Duration::from_secs(1));
    rig.frame(start);
    rig.next(start, second(test));
    let image = rig.picture(start + TRAVEL / 2);
    let new = rig.picture(start + TRAVEL);
    let small = |image: &RgbaImage| {
        let (x, y) = pixels([20, 290, 54, 370])
            .find(|&(x, y)| new.get_pixel(x, y).0[..3] == BLUE)
            .expect("a small cover");
        image.get_pixel(x + 12, y + 12).0
    };
    let half = small(&image);
    for i in 0..3 {
        let expected = f32::midpoint(f32::from(RED[i]), f32::from(BLUE[i]));
        near(f32::from(half[i]) / 255.0, expected / 255.0);
    }
}

/// A picture with more than one color, so a stretch or a shift would show.
fn scene(name: &str, sky: [u8; 3], sun: [u8; 3]) -> String {
    let path = out_dir().join(format!("scene-{name}.png"));
    RgbaImage::from_fn(192, 192, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let color = if y > 130.0 + 14.0 * (x / 24.0).sin() {
            [24, 34, 46]
        } else if (x - 96.0).hypot(y - 100.0) < 34.0 {
            sun
        } else {
            sky.map(|channel| (f32::from(channel) * (0.6 + y / 320.0)) as u8)
        };
        Rgba([color[0], color[1], color[2], 255])
    })
    .save_with_format(&path, ImageFormat::Png)
    .unwrap();
    format!("file://{}", path.display())
}

#[test]
fn pictures_of_a_track_change() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let dusk = || {
        track(
            "Evening Drive",
            "Sample Artist",
            &scene("dusk", [150, 90, 170], [255, 200, 110]),
        )
    };
    let day = || {
        track(
            "Morning Coffee",
            "Another Band",
            &scene("day", [90, 190, 200], [250, 240, 200]),
        )
    };
    let night = || {
        track(
            "Night Ferry",
            "Third Quartet",
            &scene("night", [50, 70, 160], [230, 230, 250]),
        )
    };
    let save = |rig: &mut Rig, name: &str, ms: u32| {
        let scale = 2.0;
        let size = Size::new(
            (rig.size.width * scale) as u32,
            (rig.size.height * scale) as u32,
        );
        let rgba = rig
            .renderer
            .screenshot(size, scale, BACK);
        let path = out_dir().join(format!("{name}-{ms:03}.png"));
        RgbaImage::from_raw(size.width, size.height, rgba)
            .expect("a full image")
            .save(path)
            .unwrap();
    };
    let start = Instant::now();
    let opened = start - Duration::from_secs(1);
    let resting = |track| {
        let mut rig = Rig::resting(track, start);
        rig.size.height = 290.0;
        rig.frame(start);
        rig
    };

    let mut plain = resting(dusk());
    plain.next(start, day());
    let mut longer = resting(dusk());
    longer.next(start, Track { title: LONG.to_owned(), ..day() });
    let mut shorter = resting(Track { title: LONG.to_owned(), ..day() });
    shorter.size.height = 315.0;
    shorter.next(start, dusk());
    let mut skipped = resting(dusk());
    skipped.next(start, day());
    let mut late = resting(dusk());
    late.play(start, Track { art_url: String::new(), ..day() });
    let mut never = resting(dusk());
    never.play(start, Track { art_url: String::new(), ..day() });
    let mut list = Rig::open(
        vec![player("one", dusk(), start), player("two", night(), start)],
        opened,
    );
    list.size.height = 440.0;
    list.frame(start);
    list.next(start, day());
    for ms in [0, 40, 80, 110, 150, 190, 220] {
        let now = start + ms * MS;
        if ms == 40 {
            longer.size.height = 315.0;
            shorter.size.height = 290.0;
        }
        for (rig, name) in [
            (&mut plain, "plain"),
            (&mut longer, "longer"),
            (&mut shorter, "shorter"),
            (&mut list, "list"),
        ] {
            rig.frame(now);
            save(rig, name, ms);
        }
    }
    for ms in [0, 60, 110, 150, 200, 260, 330] {
        let now = start + ms * MS;
        if ms == 110 {
            skipped.frame(now);
            skipped.next(now, night());
        }
        skipped.frame(now);
        save(&mut skipped, "skipped", ms);
    }
    for ms in [0, 60, 120, 180, 240, 300, 400] {
        let now = start + ms * MS;
        if ms == 180 {
            late.next(now, day());
        }
        late.frame(now);
        save(&mut late, "late", ms);
    }
    for ms in [0, 120, 390, 450, 510, 560, 620] {
        never.frame(start + ms * MS);
        save(&mut never, "never", ms);
    }
    println!("pictures in {}", out_dir().display());
}
