//! The slide of the calendar's months, with a fixed clock and made-up instants.

use std::borrow::Cow;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use deskshell::panel::calendar::{CONTENT, Calendar, Message};
use deskshell::panel::{self, Sources};
use deskshell_core::calendar::{Holidays, PickerCell, View};
use deskshell_ui::anim::{Easing, clock, motion};
use deskshell_ui::{Theme, fonts};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{self, Headless};
use iced::advanced::{clipboard, mouse};
use iced::window::{self, RedrawRequest};
use iced::{Color, Event, Pixels, Point, Rectangle, Size};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};
use image::RgbaImage;
use image::imageops;
use jiff::civil::{Date, date};

const FEED: &str = include_str!("fixtures/holidays.ics");
const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const WALL: Color = Color::from_rgb8(0x3a, 0x4a, 0x6b);

/// The six weeks, in the card: below its padding, the header and the weekdays.
const WEEKS: Rectangle = Rectangle { x: 10.0, y: 88.0, width: 414.0, height: 319.0 };
/// The width of a month and the gap between two columns.
const PITCH: f32 = 420.0;

fn today() -> Date {
    date(2026, 11, 13)
}

struct Popover {
    calendar: Calendar,
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    scale: f32,
    cursor: mouse::Cursor,
}

struct Frame {
    redraw: RedrawRequest,
    messages: Vec<Message>,
    image: RgbaImage,
}

impl Popover {
    fn new(scale: f32) -> Self {
        static FONTS: Once = Once::new();
        FONTS.call_once(|| {
            let mut system = font_system()
                .write()
                .expect("font system");
            for font in fonts::all() {
                system.load_font(Cow::Borrowed(font));
            }
        });
        let mut calendar = Calendar::with_clock(today);
        calendar.set_holidays(Arc::new(Holidays::parse(FEED)));
        calendar.set_scale_factor(scale);
        calendar.open();
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self {
            calendar,
            renderer,
            cache: user_interface::Cache::new(),
            scale,
            cursor: mouse::Cursor::Unavailable,
        }
    }

    /// One that has drawn this month.
    fn open(scale: f32, now: Instant) -> Self {
        let mut popover = Self::new(scale);
        popover.frame(now);
        popover
    }

    /// The month as a popover draws it that never showed another.
    fn at_rest(scale: f32, messages: &[Message]) -> RgbaImage {
        let mut popover = Self::new(scale);
        for message in messages {
            popover.calendar.update(*message);
        }
        popover.frame(Instant::now()).image
    }

    fn frame(&mut self, now: Instant) -> Frame {
        self.run(now, &[], [now]).1.remove(0)
    }

    /// One build, one batch of input, and then a frame at each of these times, up to the first
    /// that asks for no more.
    fn run(
        &mut self,
        now: Instant,
        input: &[Event],
        frames: impl IntoIterator<Item = Instant>,
    ) -> (Vec<Message>, Vec<Frame>) {
        let theme = Theme::default();
        let sources = Sources::default();
        let env = sources.env(&theme);
        let size = theme.frame_size(CONTENT);
        let pixels = Size::new(
            (size.width * self.scale).round() as u32,
            (size.height * self.scale).round() as u32,
        );
        let cache = std::mem::take(&mut self.cache);
        let mut ui = clock::at(now, || {
            UserInterface::build(
                self.calendar.view(&env),
                size,
                cache,
                &mut self.renderer,
            )
        });
        let update = |ui: &mut UserInterface<'_, _, _, _>, renderer: &mut _, events: &[_]| {
            let mut messages = Vec::new();
            let (state, _) = ui.update(
                events,
                self.cursor,
                renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            let user_interface::State::Updated { redraw_request, .. } = state else {
                panic!("the widgets are outdated");
            };
            let messages: Vec<Message> = messages
                .into_iter()
                .map(|message| match message {
                    panel::Message::Calendar(message) => message,
                    message => panic!("{message:?}"),
                })
                .collect();
            (redraw_request, messages)
        };
        let (_, answers) = update(&mut ui, &mut self.renderer, input);
        let mut drawn = Vec::new();
        for now in frames {
            let event = Event::Window(window::Event::RedrawRequested(now));
            let (redraw, messages) = update(&mut ui, &mut self.renderer, &[event]);
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                self.cursor,
            );
            let image = self
                .renderer
                .screenshot(pixels, self.scale, WALL);
            let image =
                RgbaImage::from_raw(pixels.width, pixels.height, image).expect("a full image");
            drawn.push(Frame { redraw, messages, image });
            if redraw == RedrawRequest::Wait {
                break;
            }
        }
        self.cache = ui.into_cache();
        (answers, drawn)
    }

    /// One batch of input and the update it brings, without a frame.
    fn input(&mut self, now: Instant, events: &[Event]) -> Vec<Message> {
        let (messages, _) = self.run(now, events, []);
        self.apply(now, &messages);
        messages
    }

    /// The message handler and the rebuild that follows it.
    fn apply(&mut self, now: Instant, messages: &[Message]) {
        for message in messages {
            self.calendar.update(*message);
        }
        self.run(now, &[], []);
    }

    /// Frames at 240 Hz from the change on, up to the one that asks for no more. Nothing builds
    /// the view between them, so `diff` cannot do the work of a frame.
    fn slide(&mut self, start: Instant) -> Vec<(Duration, Frame)> {
        let times = || (0..200).map(|frame| frame * FRAME);
        let (_, frames) = self.run(start, &[], times().map(|after| start + after));
        let last = frames.last().expect("a frame");
        assert_eq!(last.redraw, RedrawRequest::Wait, "it never rests");
        times().zip(frames).collect()
    }
}

fn notch(y: f32) -> Event {
    Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x: 0.0, y } })
}

fn over(x: f32, y: f32) -> mouse::Cursor {
    mouse::Cursor::Available(Point::new(WEEKS.x + x, WEEKS.y + y))
}

/// How far the new month is from its place, in physical pixels.
fn left(pitch: f32, time: Duration) -> i32 {
    let part = time.as_secs_f32() / motion::TRAVEL.as_secs_f32();
    (pitch * (1.0 - Easing::InOut.apply(part))).round() as i32
}

#[derive(Clone, Copy)]
struct Area {
    left: i32,
    right: i32,
    top: u32,
    bottom: u32,
}

impl Area {
    fn weeks(scale: f32) -> Self {
        let edge = |at: f32| at * scale;
        Self {
            left: edge(WEEKS.x).ceil() as i32,
            right: edge(WEEKS.x + WEEKS.width).floor() as i32,
            top: edge(WEEKS.y).ceil() as u32,
            bottom: edge(WEEKS.y + WEEKS.height).floor() as u32,
        }
    }
}

/// Whether a month drawn `by` px from its place shows its pixels at rest, where it is not cut.
/// The columns at the cut are left out, as at a fraction of a pixel they are blended. At such a
/// scale a few pixels on the edges of glyphs and discs round to a slightly different tone.
fn shows(image: &RgbaImage, month: &RgbaImage, by: i32, area: Area) -> bool {
    let columns = (area.left + by).max(area.left) + 1..(area.right + by).min(area.right) - 1;
    assert!(!columns.is_empty(), "nothing to compare at {by}");
    (area.top..area.bottom).all(|y| {
        columns.clone().all(|x| {
            let moved = image.get_pixel(x as u32, y).0;
            let still = month.get_pixel((x - by) as u32, y).0;
            moved
                .iter()
                .zip(still)
                .all(|(moved, still)| moved.abs_diff(still) < 20)
        })
    })
}

/// The first pixel beside the weeks that is not the same. At scale 1.
fn differs_beside_the_weeks(a: &RgbaImage, b: &RgbaImage) -> Option<(u32, u32)> {
    a.enumerate_pixels()
        .filter(|(x, y, _)| !WEEKS.contains(Point::new(*x as f32, *y as f32)))
        .find(|(x, y, pixel)| b.get_pixel(*x, *y) != *pixel)
        .map(|(x, y, _)| (x, y))
}

#[test]
fn both_months_move_as_they_are_at_rest() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    for scale in [1.0, 1.25, 1.5] {
        for (message, sign) in [(Message::Navigate(1), 1), (Message::Navigate(-1), -1)] {
            let old = Popover::at_rest(scale, &[]);
            let new = Popover::at_rest(scale, &[message]);
            let start = Instant::now();
            let mut popover = Popover::open(scale, start - MS);
            popover.apply(start, &[message]);
            let pitch = (PITCH * scale).round();
            let area = Area::weeks(scale);
            let times = [60, 90, 110, 130, 160, 220].map(|ms| ms * MS);
            let (_, frames) = popover.run(start, &[], times.map(|time| start + time));
            let (last, moving) = frames.split_last().expect("frames");
            assert_eq!(moving.len(), 5);
            for (time, frame) in times.into_iter().zip(moving) {
                let at = sign * left(pitch, time);
                assert!(
                    shows(&frame.image, &new, at, area),
                    "the new month at {at}, {scale}"
                );
                let at = at - sign * pitch as i32;
                assert!(
                    shows(&frame.image, &old, at, area),
                    "the old month at {at}, {scale}"
                );
            }
            assert_eq!(last.redraw, RedrawRequest::Wait);
            assert!(last.image == new, "at rest, {scale}");
        }
    }
}

#[test]
fn only_the_weeks_move() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let changes: [(&[Message], Message); 5] = [
        (&[], Message::Navigate(1)),
        (&[], Message::Wheel(1.0)),
        (&[], Message::Select(date(2026, 12, 5))),
        (&[], Message::Select(date(2027, 4, 14))),
        (
            &[Message::Select(date(2026, 11, 20)), Message::Navigate(7)],
            Message::Today,
        ),
    ];
    for (before, change) in changes {
        let start = Instant::now();
        let mut popover = Popover::new(1.0);
        for message in before {
            popover.calendar.update(*message);
        }
        popover.frame(start - MS);
        popover.apply(start, &[change]);
        let mut messages = before.to_vec();
        messages.push(change);
        let rest = Popover::at_rest(1.0, &messages);
        let frames = popover.slide(start);
        assert!(frames.len() > 40, "{change:?} did not slide");
        for (time, frame) in &frames {
            assert_eq!(
                differs_beside_the_weeks(&frame.image, &rest),
                None,
                "{change:?} at {time:?}"
            );
            assert_eq!(
                frame.messages,
                [],
                "a frame of {change:?} at {time:?}"
            );
        }
        assert!(frames.last().expect("frames").1.image == rest);
    }
}

#[test]
fn a_wheel_notch_slides_under_a_still_pointer() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut popover = Popover::open(1.0, start - 3 * MS);
    popover.cursor = over(150.0, 130.0);
    let entered = popover.frame(start - 2 * MS).messages;
    assert_eq!(entered, [Message::Hover(16)]);
    popover.apply(start - 2 * MS, &entered);
    popover.frame(start - MS);

    assert_eq!(
        popover.input(start, &[notch(-1.0)]),
        [Message::Wheel(-1.0)]
    );
    assert_eq!(popover.calendar.title(), ("December", "2026"));
    let frames = popover.slide(start);
    assert!(frames.len() > 40);
    for (time, frame) in &frames {
        assert_eq!(frame.messages, [], "{time:?}");
    }
    assert_eq!(popover.calendar.hovered(), Some(16));
    let (time, frame) = &frames[24];
    assert!(
        shows(
            &frame.image,
            &Popover::at_rest(1.0, &[]),
            left(PITCH, *time) - PITCH as i32,
            Area::weeks(1.0)
        ),
        "the old month has no hover"
    );

    popover.input(start + 300 * MS, &[notch(-1.0)]);
    popover.frame(start + 340 * MS);
    let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
    let january = popover.calendar.days()[16].date;
    assert_eq!(january, date(2027, 1, 12));
    assert_eq!(
        popover.input(start + 341 * MS, &[press, release]),
        [Message::Select(january)],
        "a click on the way takes the day that will be there"
    );
}

#[test]
fn notches_that_come_faster_than_frames_end_at_their_month() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let rest = Popover::at_rest(1.0, &[Message::Navigate(3)]);
    let old = Popover::at_rest(1.0, &[]);
    let batches: [&[&[f32]]; 2] = [&[&[-1.0, -1.0, -1.0]], &[&[-1.0], &[-1.0], &[-1.0]]];
    for batches in batches {
        let mut popover = Popover::open(1.0, start - MS);
        for batch in batches {
            let events: Vec<Event> = batch
                .iter()
                .map(|y| notch(*y))
                .collect();
            // Between two cells, so no hover shows.
            popover.cursor = over(57.0, 20.0);
            let messages = popover.input(start, &events);
            assert_eq!(messages.len(), batch.len());
            popover.cursor = mouse::Cursor::Unavailable;
        }
        assert_eq!(popover.calendar.title(), ("February", "2027"));
        let first = popover.frame(start).image;
        assert!(
            shows(&first, &old, 0, Area::weeks(1.0)),
            "it starts on what was on screen"
        );
        let frames = popover.slide(start);
        let (time, frame) = &frames[18];
        assert!(
            shows(
                &frame.image,
                &rest,
                left(PITCH, *time),
                Area::weeks(1.0)
            ),
            "one batch or three, it starts slowly"
        );
        let (time, last) = frames.last().expect("frames");
        assert!(*time <= motion::TRAVEL && last.image == rest);
    }
}

#[test]
fn the_year_page_does_not_slide() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let march = PickerCell { year: 2026, month: 3, dim: false, today: false };
    let mut popover = Popover::open(1.0, start - MS);
    popover.apply(start, &[Message::Navigate(1)]);
    popover.frame(start + 60 * MS);
    popover.apply(start + 61 * MS, &[Message::Promote]);
    let year = popover.frame(start + 61 * MS);
    assert_eq!(popover.calendar.state().view(), View::Months);
    assert_eq!(year.redraw, RedrawRequest::Wait);
    assert!(year.image == Popover::at_rest(1.0, &[Message::Navigate(1), Message::Promote]));

    popover.apply(start + 70 * MS, &[Message::Cell(march)]);
    let month = popover.frame(start + 70 * MS);
    assert_eq!(month.redraw, RedrawRequest::Wait);
    assert!(month.image == Popover::at_rest(1.0, &[Message::Promote, Message::Cell(march)]));
}

#[test]
fn a_change_that_keeps_the_month_does_not_slide() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    let start = Instant::now();
    let mut popover = Popover::open(1.0, start - MS);
    for message in
        [Message::Select(date(2026, 11, 20)), Message::Today, Message::Midnight(date(2026, 11, 14))]
    {
        popover.apply(start, &[message]);
        assert_eq!(
            popover.frame(start).redraw,
            RedrawRequest::Wait,
            "{message:?}"
        );
    }
}

#[test]
fn with_motion_off_the_month_jumps() {
    let _motion = motion::isolate(motion::State { on: false, ..motion::State::DEFAULT });
    let start = Instant::now();
    let mut popover = Popover::open(1.0, start - MS);
    popover.apply(start, &[Message::Navigate(1)]);
    let frame = popover.frame(start);
    assert_eq!(frame.redraw, RedrawRequest::Wait);
    assert!(frame.image == Popover::at_rest(1.0, &[Message::Navigate(1)]));
}

/// Three rows to look at: the next month, the one before, and three notches 40 ms apart.
#[test]
fn a_sheet_of_the_slide() {
    let _motion = motion::isolate(motion::State::DEFAULT);
    type Row<'a> = ([u32; 7], &'a [(u32, i32)]);
    let one = [0, 60, 90, 110, 130, 160, 220];
    let rows: [Row<'_>; 3] = [
        (one, &[(0, 1)]),
        (one, &[(0, -1)]),
        (
            [0, 60, 85, 110, 135, 170, 300],
            &[(0, 1), (40, 1), (80, 1)],
        ),
    ];
    let (width, height) = (434, 420);
    let mut sheet = RgbaImage::new(
        width * one.len() as u32,
        height * rows.len() as u32,
    );
    for ((times, changes), y) in rows
        .iter()
        .zip((0..).step_by(height as usize))
    {
        let start = Instant::now();
        let mut popover = Popover::open(1.0, start - MS);
        let mut changes = changes.iter().peekable();
        for (time, x) in times
            .iter()
            .zip((0..).step_by(width as usize))
        {
            while let Some((at, by)) = changes.next_if(|(at, _)| at <= time) {
                popover.frame(start + *at * MS);
                popover.apply(start + *at * MS, &[Message::Navigate(*by)]);
            }
            let frame = popover.frame(start + *time * MS).image;
            let part = imageops::crop_imm(&frame, 0, 0, width, height).to_image();
            imageops::replace(&mut sheet, &part, x, y);
        }
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/calendar-slide");
    fs::create_dir_all(&dir).expect("output dir");
    let path = dir.join("sheet.png");
    sheet.save(&path).expect("write PNG");
    println!("the slide is in {}", path.display());
}
