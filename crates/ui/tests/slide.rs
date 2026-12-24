//! The pages that slide in an order, driven as iced_exwlshell drives a surface.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use deskshell_ui::anim::motion::{self, State, isolate};
use deskshell_ui::anim::{Easing, clock, progress};
use deskshell_ui::{fonts, slide};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{Tree, Widget};
use iced::advanced::{Renderer as _, clipboard, mouse};
use iced::widget::{Space, container, mouse_area, responsive};
use iced::window::{self, RedrawRequest};
use iced::{Background, Color, Element, Event, Length, Padding, Pixels, Point, Rectangle, Size};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const SURFACE: Size = Size::new(140.0, 40.0);
const LEFT: f32 = 20.0;
const TOP: f32 = 10.0;
const WIDTH: f32 = 100.0;
const GAP: f32 = 5.0;
const PITCH: i32 = 105;

const WALL: Color = Color::from_rgb8(9, 9, 9);
const AWAY: mouse::Cursor = mouse::Cursor::Unavailable;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Message {
    Pressed(u8),
    Entered(u8),
    Left(u8),
}

/// `tone` stands for all that can change on a page while its key stays.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Page {
    key: u8,
    tone: u8,
}

const fn page(key: u8) -> Page {
    Page { key, tone: 0 }
}

impl Page {
    const BLUE: u8 = 200;

    fn color(self) -> Color {
        Color::from_rgb8(20 * self.key + 30, self.tone, Self::BLUE)
    }

    fn of([red, tone, blue, _]: [u8; 4]) -> Self {
        assert_eq!(blue, Self::BLUE, "a pixel between two colours");
        assert_eq!(red % 20, 10, "a pixel between two colours: {red}");
        Self { key: (red - 30) / 20, tone }
    }
}

type Built = RefCell<Vec<(Page, bool)>>;

fn plate<'a>(page: Page) -> Element<'a, Message> {
    container(Space::new())
        .width(WIDTH)
        .height(20)
        .style(move |_| container::Style {
            background: Some(Background::Color(page.color())),
            // So an edge at a fraction of a pixel shows as a third colour.
            snap: false,
            ..container::Style::default()
        })
        .into()
}

/// A plate that takes this tone while the pointer is over it, which only `draw` tells it.
struct Lit(Page);

impl Lit {
    const TONE: u8 = 90;
}

impl Widget<Message, iced::Theme, iced::Renderer> for Lit {
    fn size(&self) -> Size<Length> {
        Size::new(WIDTH.into(), 20.into())
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(Size::new(WIDTH, 20.0))
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let tone = if cursor.is_over(bounds) { Self::TONE } else { 0 };
        let color = Page { tone, ..self.0 }.color();
        renderer.fill_quad(
            renderer::Quad { bounds, ..renderer::Quad::default() },
            color,
        );
    }
}

fn placed<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(Padding { left: LEFT, top: TOP, ..Padding::ZERO })
        .into()
}

fn sliding<'a>(page: &'a Page, built: &'a Built, scale: f32) -> Element<'a, Message> {
    let pages = slide(page.key, page, move |page: &Page, old| {
        built.borrow_mut().push((*page, old));
        mouse_area(plate(*page))
            .on_press(Message::Pressed(page.key))
            .on_enter(Message::Entered(page.key))
            .on_exit(Message::Left(page.key))
            .into()
    });
    placed(pages.gap(GAP).scale_factor(scale))
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    scale: f32,
    cursor: mouse::Cursor,
    built: Built,
    /// Before these frames of a build the surface gets a new size, which diffs that build again.
    resizes: &'static [usize],
}

#[derive(Debug)]
struct Drawn {
    /// The left edge and the width of each page, in physical pixels from the box's left edge.
    pages: Vec<(Page, i32, i32)>,
    redraw: RedrawRequest,
    messages: Vec<Message>,
    pixels: Vec<u8>,
}

impl Drawn {
    fn keys(&self) -> Vec<u8> {
        self.pages
            .iter()
            .map(|(page, ..)| page.key)
            .collect()
    }

    /// Where the page would start if nothing cut it.
    fn at(&self, key: u8) -> i32 {
        let (_, left, width) = self
            .pages
            .iter()
            .find(|(page, ..)| page.key == key)
            .unwrap_or_else(|| panic!("no page {key} in {:?}", self.pages));
        if *left > 0 { *left } else { left + width - WIDTH as i32 }
    }

    fn rests_on(&self, page: Page) -> bool {
        self.pages == [(page, 0, WIDTH as i32)] && self.redraw == RedrawRequest::Wait
    }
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
            scale: 1.0,
            cursor: AWAY,
            built: Built::default(),
            resizes: &[],
        }
    }

    /// One that shows `page` at rest.
    fn on(page: Page, now: Instant) -> Self {
        let mut surface = Self::new();
        assert!(surface.frame(page, now).rests_on(page));
        surface
    }

    /// One build and then these events on it, up to the first that asks for no more frames.
    fn run(
        &mut self,
        view: Element<'_, Message>,
        now: Instant,
        events: impl IntoIterator<Item = Event>,
    ) -> Vec<Drawn> {
        let cache = std::mem::take(&mut self.cache);
        let size = Size::new(
            (SURFACE.width * self.scale).round() as u32,
            (SURFACE.height * self.scale).round() as u32,
        );
        let mut ui = clock::at(now, || {
            UserInterface::build(view, SURFACE, cache, &mut self.renderer)
        });
        let mut drawn = Vec::new();
        for (nth, event) in events.into_iter().enumerate() {
            if self.resizes.contains(&nth)
                && let Event::Window(window::Event::RedrawRequested(now)) = event
            {
                let size = SURFACE + Size::new(0.0, 10.0 * nth as f32);
                ui = clock::at(now, || ui.relayout(size, &mut self.renderer));
            }
            let mut messages = Vec::new();
            let (state, _) = ui.update(
                &[event],
                self.cursor,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            let user_interface::State::Updated { redraw_request, .. } = state else {
                panic!("the widgets are outdated");
            };
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                self.cursor,
            );
            let pixels = self
                .renderer
                .screenshot(size, self.scale, WALL);
            drawn.push(Drawn {
                pages: pages(&pixels, size.width as usize, self.scale),
                redraw: redraw_request,
                messages,
                pixels,
            });
            if redraw_request == RedrawRequest::Wait {
                break;
            }
        }
        self.cache = ui.into_cache();
        drawn
    }

    fn send(&mut self, page: Page, now: Instant, event: Event) -> Drawn {
        let built = std::mem::take(&mut self.built);
        let drawn = self
            .run(sliding(&page, &built, self.scale), now, [event])
            .remove(0);
        self.built = built;
        drawn
    }

    fn frame(&mut self, page: Page, now: Instant) -> Drawn {
        self.send(page, now, redraw(now))
    }

    /// A rebuild without a frame, as when a second message comes before the first is drawn.
    fn rebuild(&mut self, page: Page, now: Instant) {
        let built = std::mem::take(&mut self.built);
        assert!(
            self.run(sliding(&page, &built, self.scale), now, [])
                .is_empty()
        );
        self.built = built;
    }

    /// Frames at 240 Hz from the change on, up to the one that asks for no more. Nothing builds
    /// the view between them, so `diff` cannot do the work of a frame.
    fn slide(&mut self, page: Page, start: Instant) -> Vec<(Duration, Drawn)> {
        let times = || (0..200).map(|frame| frame * FRAME);
        let built = std::mem::take(&mut self.built);
        let frames = times().map(|after| redraw(start + after));
        let drawn = self.run(sliding(&page, &built, self.scale), start, frames);
        self.built = built;
        let last = drawn.last().expect("a frame");
        assert_eq!(last.redraw, RedrawRequest::Wait, "it never rests");
        times().zip(drawn).collect()
    }
}

fn redraw(now: Instant) -> Event {
    Event::Window(window::Event::RedrawRequested(now))
}

fn press() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
}

/// The pages in the middle row. The wall shows between two of them and beside the box.
fn pages(pixels: &[u8], width: usize, scale: f32) -> Vec<(Page, i32, i32)> {
    let (pixels, _) = pixels.as_chunks::<4>();
    let row = (TOP * scale) as usize + 5;
    let left = (LEFT * scale) as i32;
    let mut pages: Vec<(Page, i32, i32)> = Vec::new();
    for (x, pixel) in pixels[row * width..][..width]
        .iter()
        .enumerate()
    {
        if *pixel == WALL.into_rgba8() {
            continue;
        }
        let (page, x) = (Page::of(*pixel), x as i32 - left);
        match pages.last_mut() {
            Some((last, start, width)) if *last == page && *start + *width == x => *width += 1,
            _ => pages.push((page, x, 1)),
        }
    }
    pages
}

/// The part of the way that is left after `time`.
fn left(easing: Easing, time: Duration) -> f32 {
    let start = Instant::now();
    1.0 - easing.apply(progress(start + time, start, motion::TRAVEL))
}

fn cut(key: u8, at: i32) -> Option<(Page, i32, i32)> {
    let (start, end) = (at.max(0), (at + WIDTH as i32).min(WIDTH as i32));
    (end > start).then_some((page(key), start, end - start))
}

#[test]
fn a_later_page_comes_from_the_right_and_an_earlier_one_from_the_left() {
    let _motion = isolate(State::DEFAULT);
    for (old, new, from) in [(4, 5, PITCH), (4, 3, -PITCH), (2, 7, PITCH), (7, 0, -PITCH)] {
        let start = Instant::now();
        let mut surface = Surface::on(page(old), start - 50 * MS);
        let frames = surface.slide(page(new), start);
        for (time, drawn) in &frames {
            let at = (from as f32 * left(Easing::InOut, *time)).round() as i32;
            let mut wanted: Vec<_> = [cut(old, at - from), cut(new, at)]
                .into_iter()
                .flatten()
                .collect();
            wanted.sort_by_key(|(_, left, _)| *left);
            assert_eq!(drawn.pages, wanted, "{old} to {new} at {time:?}");
        }
        let (time, last) = frames.last().expect("frames");
        assert!(last.rests_on(page(new)));
        assert!(
            (180 * MS..=motion::TRAVEL).contains(time),
            "{time:?}"
        );
        assert!(
            frames
                .iter()
                .any(|(_, drawn)| drawn.pages.len() == 2)
        );
    }
}

#[test]
fn at_rest_it_draws_the_plain_page() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut plain = Surface::new();
    let plain = plain
        .run(placed(plate(page(5))), start, [redraw(start)])
        .remove(0);
    let mut surface = Surface::on(page(4), start);
    let frames = surface.slide(page(5), start);
    let (_, last) = frames.last().expect("frames");
    assert!(last.pixels == plain.pixels);
    let (_, half) = &frames[frames.len() / 2];
    assert!(half.pixels != plain.pixels);
    let later = surface.frame(page(5), start + 400 * MS);
    assert!(later.rests_on(page(5)) && later.pixels == plain.pixels);
}

#[test]
fn the_pages_move_by_whole_physical_pixels() {
    let _motion = isolate(State::DEFAULT);
    for (scale, pitch) in [(1.25, 131), (1.5, 158), (1.75, 184), (2.0, 210)] {
        let start = Instant::now();
        let mut surface = Surface::new();
        surface.scale = scale;
        let width = (WIDTH * scale) as i32;
        surface.frame(page(1), start - MS);
        // `Page::of` refuses a mixed pixel, so every edge in these frames is whole.
        for (time, drawn) in surface.slide(page(2), start) {
            let [(_, old, shown), (_, new, _)] = drawn.pages[..] else {
                continue;
            };
            assert_eq!(old, 0);
            assert_eq!(
                new - (shown - width),
                pitch,
                "{scale} at {time:?}"
            );
        }
    }
}

#[test]
fn a_rebuild_on_every_frame_changes_nothing() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    let frames = surface.slide(page(2), start);
    let mut rebuilt = Surface::on(page(1), start - MS);
    for (time, drawn) in &frames {
        let again = rebuilt.frame(page(2), start + *time);
        assert_eq!(again.pages, drawn.pages, "{time:?}");
        assert_eq!(again.redraw, drawn.redraw, "{time:?}");
    }
}

#[test]
fn a_resize_on_the_way_changes_nothing() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let slide = |resizes| {
        let mut surface = Surface::on(page(1), start - MS);
        surface.rebuild(page(2), start);
        surface.frame(page(2), start + 100 * MS);
        surface.resizes = resizes;
        surface.built.borrow_mut().clear();
        let frames = surface.slide(page(3), start + 104 * MS);
        (frames, surface.built.take())
    };
    let ((plain, built), (resized, again)) = (slide(&[]), slide(&[0, 12, 13, 30]));
    assert_eq!(resized.len(), plain.len());
    for ((time, resized), (_, plain)) in resized.iter().zip(&plain) {
        assert_eq!(resized.pages, plain.pages, "{time:?}");
        assert_eq!(resized.redraw, plain.redraw, "{time:?}");
    }
    assert_eq!(
        built,
        [(page(3), false), (page(1), true), (page(2), true)]
    );
    assert_eq!(again, built, "no page is built again");
}

#[test]
fn a_change_on_the_way_goes_on_from_what_is_on_screen() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    surface.frame(page(2), start);
    let before = surface.frame(page(2), start + 100 * MS);
    assert_eq!(before.keys(), [1, 2]);
    let second = start + 104 * MS;
    let joined = surface.frame(page(3), second);
    assert_eq!(joined.pages, before.pages, "nothing jumps");

    let from = (1.0 + left(Easing::InOut, 100 * MS)) * PITCH as f32;
    let mut seen = Vec::new();
    for (time, drawn) in surface.slide(page(3), second) {
        let at = (from * left(Easing::OutCubic, time)).round() as i32;
        let wanted: Vec<_> = [cut(1, at - 2 * PITCH), cut(2, at - PITCH), cut(3, at)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(drawn.pages, wanted, "{time:?}");
        assert!(drawn.pages.len() <= 2);
        seen.push((time, drawn));
    }
    let (time, last) = seen.last().expect("frames");
    assert!(last.rests_on(page(3)));
    assert!(
        *time <= motion::TRAVEL,
        "a full slide after the last change at most: {time:?}"
    );
}

#[test]
fn a_page_that_comes_back_turns_from_where_it_is() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    surface.frame(page(2), start);
    let before = surface.frame(page(2), start + 100 * MS);
    let turned = start + 104 * MS;
    let frames = surface.slide(page(1), turned);
    assert_eq!(frames[0].1.pages, before.pages);
    let mut last = before.at(1);
    for (time, drawn) in &frames {
        let at = drawn.at(1);
        assert!(at >= last, "{time:?}");
        last = at;
    }
    assert!(
        frames
            .last()
            .expect("frames")
            .1
            .rests_on(page(1))
    );
}

#[test]
fn several_changes_before_a_frame_are_one_slide() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    for key in [2, 3] {
        surface.rebuild(page(key), start);
    }
    let frames = surface.slide(page(4), start);
    for (time, drawn) in &frames {
        assert!(
            drawn
                .keys()
                .iter()
                .all(|key| [1, 4].contains(key)),
            "{:?} at {time:?}",
            drawn.pages
        );
    }
    let (time, last) = frames.last().expect("frames");
    assert!(last.rests_on(page(4)) && *time <= motion::TRAVEL);
}

#[test]
fn changes_before_a_frame_take_the_curve_of_one() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    surface.rebuild(page(2), start - MS);
    surface.rebuild(page(3), start);
    for (time, drawn) in surface.slide(page(3), start) {
        let at = (PITCH as f32 * left(Easing::InOut, time)).round() as i32;
        let wanted: Vec<_> = [cut(1, at - PITCH), cut(3, at)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(drawn.pages, wanted, "from rest at {time:?}");
    }

    let mut surface = Surface::on(page(1), start - MS);
    surface.rebuild(page(2), start);
    let before = surface.frame(page(2), start + 100 * MS);
    let second = start + 104 * MS;
    surface.rebuild(page(3), second - MS);
    surface.rebuild(page(4), second);
    // Page 3 never came into view, so page 4 takes its place.
    let from = (1.0 + left(Easing::InOut, 100 * MS)) * PITCH as f32;
    let frames = surface.slide(page(4), second);
    assert_eq!(frames[0].1.pages, before.pages);
    for (time, drawn) in frames {
        let at = (from * left(Easing::OutCubic, time)).round() as i32;
        let wanted: Vec<_> = [cut(1, at - 2 * PITCH), cut(2, at - PITCH), cut(4, at)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(drawn.pages, wanted, "on the way at {time:?}");
    }
}

#[test]
fn quick_input_never_lags_or_piles_up() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(0), start - MS);
    let mut now = start;
    let mut last = None;
    for key in 1..=9 {
        for _ in 0..7 {
            surface.built.borrow_mut().clear();
            let drawn = surface.frame(page(key), now);
            let old = surface
                .built
                .borrow()
                .iter()
                .filter(|(_, old)| *old)
                .count();
            assert!(old <= 2, "{old} old pages at {key}");
            assert!((1..=2).contains(&drawn.pages.len()));
            if let Some((page, at)) = last
                && drawn.keys().contains(&page)
            {
                assert!(drawn.at(page) <= at, "it turned back");
            }
            let first = drawn.keys()[0];
            last = Some((first, drawn.at(first)));
            now += FRAME;
        }
    }
    let shown = last.expect("a page").0;
    assert!(shown >= 5, "still on page {shown}");
    let frames = surface.slide(page(9), now);
    let (time, end) = frames.last().expect("frames");
    assert!(end.rests_on(page(9)) && *time <= motion::TRAVEL);
}

#[test]
fn the_side_is_that_of_what_is_on_screen() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    for key in [2, 3, 4] {
        surface.rebuild(page(key), start);
    }
    surface.frame(page(3), start);
    let drawn = surface.frame(page(3), start + 100 * MS);
    assert_eq!(
        drawn.keys(),
        [1, 3],
        "3 is before 4, but only 1 was ever seen"
    );

    for (first, second, drawn) in [(2, 8, [5, 2]), (8, 2, [8, 5])] {
        let mut surface = Surface::on(page(first), start - MS);
        surface.frame(page(second), start);
        surface.frame(page(second), start + 100 * MS);
        surface.frame(page(5), start + 101 * MS);
        assert_eq!(
            surface
                .frame(page(5), start + 180 * MS)
                .keys(),
            drawn,
            "between both, the last step decides"
        );
    }
}

#[test]
fn with_motion_off_it_jumps() {
    for off in [State { scale: 0.0, on: true }, State { scale: 1.0, on: false }] {
        let _motion = isolate(off);
        let start = Instant::now();
        let mut surface = Surface::on(page(1), start - MS);
        surface.built.borrow_mut().clear();
        assert!(
            surface
                .frame(page(2), start)
                .rests_on(page(2))
        );
        assert_eq!(
            *surface.built.borrow(),
            [(page(2), false)],
            "no old page is even built"
        );
    }
}

#[test]
fn a_new_motion_setting_ends_the_slide() {
    for new in [State { scale: 2.0, on: true }, State { scale: 0.0, on: true }] {
        let _motion = isolate(State::DEFAULT);
        let start = Instant::now();
        let mut surface = Surface::on(page(1), start - MS);
        surface.frame(page(2), start);
        assert_eq!(
            surface
                .frame(page(2), start + 80 * MS)
                .keys(),
            [1, 2]
        );
        motion::set_scale(1.0);
        assert_eq!(
            surface
                .frame(page(2), start + 90 * MS)
                .keys(),
            [1, 2],
            "the same setting changes nothing"
        );
        motion::set_scale(new.scale);
        assert!(
            surface
                .frame(page(2), start + 100 * MS)
                .rests_on(page(2))
        );
    }
}

#[test]
fn it_follows_the_motion_scale() {
    let time = |scale| {
        let _motion = isolate(State { scale, on: true });
        let start = Instant::now();
        let mut surface = Surface::on(page(1), start - MS);
        let frames = surface.slide(page(2), start);
        frames
            .last()
            .expect("frames")
            .0
            .as_secs_f32()
    };
    let ratio = time(2.0) / time(1.0);
    assert!((ratio - 2.0).abs() < 0.05, "{ratio}");
}

#[test]
fn a_change_without_a_frame_is_done_when_one_comes() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    surface.rebuild(page(2), start);
    surface.built.borrow_mut().clear();
    surface.rebuild(page(2), start + 230 * MS);
    assert_eq!(
        *surface.built.borrow(),
        [(page(2), false)],
        "the old page is dropped without a frame"
    );
    assert!(
        surface
            .frame(page(2), start + 5_000 * MS)
            .rests_on(page(2))
    );

    let mut surface = Surface::on(page(1), start - MS);
    let page = page(2);
    let built = Built::default();
    let late = redraw(start + 5_000 * MS);
    let drawn = surface.run(sliding(&page, &built, 1.0), start, [late]);
    assert!(
        drawn[0].rests_on(page),
        "with no rebuild in between"
    );
}

#[test]
fn what_was_never_on_screen_does_not_slide() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::new();
    surface.rebuild(page(1), start);
    assert!(
        surface
            .frame(page(2), start + MS)
            .rests_on(page(2))
    );
}

#[test]
fn an_old_page_leaves_as_it_was() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let toned = |key, tone| Page { key, tone };
    let mut surface = Surface::on(toned(1, 10), start - 2 * MS);
    surface.frame(toned(1, 20), start - MS);
    surface.frame(toned(2, 30), start);
    let drawn = surface.frame(toned(2, 40), start + 100 * MS);
    let pages: Vec<Page> = drawn
        .pages
        .iter()
        .map(|(page, ..)| *page)
        .collect();
    assert_eq!(pages, [toned(1, 20), toned(2, 40)]);
}

#[test]
fn the_new_page_takes_input_at_its_place_from_the_start() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - 2 * MS);
    surface.cursor = mouse::Cursor::Available(Point::new(LEFT + 30.0, TOP + 5.0));
    let over = surface.frame(page(1), start - MS);
    assert_eq!(over.messages, [Message::Entered(1)]);

    let mut now = start;
    loop {
        assert!(now < start + 400 * MS, "it never rests");
        let drawn = surface.frame(page(2), now);
        assert_eq!(
            drawn.messages,
            [],
            "a still pointer at {:?}",
            now - start
        );
        let pressed = surface.send(page(2), now, press());
        assert_eq!(pressed.messages, [Message::Pressed(2)]);
        if drawn.redraw == RedrawRequest::Wait {
            break;
        }
        now += FRAME;
    }
    assert!(now > start + 100 * MS);
}

#[test]
fn an_old_page_gets_no_cursor() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let view = |page: &'static Page| {
        placed(slide(page.key, page, |page, _| {
            Element::new(Lit(*page))
        }))
    };
    let mut surface = Surface::new();
    // Only the drawing moves, so it is over the layout of both pages in every frame.
    surface.cursor = mouse::Cursor::Available(Point::new(LEFT + 50.0, TOP + 5.0));
    let lit = |key| Page { key, tone: Lit::TONE };
    let still = surface.run(
        view(const { &page(1) }),
        start - MS,
        [redraw(start - MS)],
    );
    assert!(still[0].rests_on(lit(1)));
    let times = [40, 80, 110, 140, 180, 220].map(|ms| redraw(start + ms * MS));
    let frames = surface.run(view(const { &page(2) }), start, times);
    let (last, moving) = frames.split_last().expect("frames");
    assert_eq!(moving.len(), 5);
    for drawn in moving {
        let shown: Vec<Page> = drawn
            .pages
            .iter()
            .map(|(page, ..)| *page)
            .collect();
        assert_eq!(shown, [page(1), lit(2)]);
    }
    assert!(last.rests_on(lit(2)));
}

#[test]
fn a_press_beside_the_box_hits_no_moving_page() {
    let _motion = isolate(State::DEFAULT);
    let start = Instant::now();
    let mut surface = Surface::on(page(1), start - MS);
    surface.cursor = mouse::Cursor::Available(Point::new(LEFT + WIDTH + 4.0, TOP + 5.0));
    surface.frame(page(2), start);
    surface.frame(page(2), start + 60 * MS);
    let pressed = surface.send(page(2), start + 60 * MS, press());
    assert_eq!(pressed.messages, []);
}

#[test]
fn a_frame_builds_and_lays_out_nothing() {
    const ONE: &Page = &page(1);
    const TWO: &Page = &page(2);
    let _motion = isolate(State::DEFAULT);
    let (built, layouts) = (Cell::new(0), Cell::new(0));
    let view = |page: &'static Page| {
        let pages = slide(page.key, page, |page: &Page, _| {
            built.set(built.get() + 1);
            let page = *page;
            let layouts = &layouts;
            responsive(move |_| {
                layouts.set(layouts.get() + 1);
                plate(page)
            })
            .width(WIDTH)
            .height(20)
            .into()
        });
        placed(pages.gap(GAP))
    };
    let start = Instant::now();
    let times = [0, 40, 80, 120].map(|ms| start + ms * MS);
    let costs = [1, 4].map(|frames| {
        let mut surface = Surface::new();
        surface.run(view(ONE), start - MS, [redraw(start - MS)]);
        built.take();
        layouts.take();
        let drawn = surface.run(
            view(TWO),
            start,
            times
                .map(redraw)
                .into_iter()
                .take(frames),
        );
        assert_eq!(drawn[frames - 1].redraw, RedrawRequest::NextFrame);
        (built.take(), layouts.take())
    });
    assert_eq!(costs[0], costs[1], "one frame and four");
    assert_eq!(costs[0].0, 2, "each page once per rebuild");
}
