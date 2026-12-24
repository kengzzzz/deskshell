//! A column of lines that fade through to new ones, each at its own place.

use std::array;
use std::mem;
use std::time::{Duration, Instant};

use deskshell_ui::anim::{clock, motion, progress};
use deskshell_ui::text::{Tone, thai_runs};
use deskshell_ui::theme::dim;
use iced::advanced::layout::{self, Layout};
use iced::advanced::text::{
    self, Difference, Paragraph as _, Renderer as _, Shaping, Span, Wrapping,
};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, renderer};
use iced::font::Weight;
use iced::widget::container;
use iced::{
    Background, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer,
    Size, Theme, Vector, mouse, window,
};

use super::fade::{Gate, Other};

/// The old text is gone before the new one shows, and leaving takes the smaller part.
pub const OUT: Duration = motion::QUICK;
pub const IN: Duration = motion::TRAVEL.saturating_sub(OUT);

const SPACING: f32 = 4.0;
const CHIP_HEIGHT: f32 = 24.0;
const CHIP_PAD: f32 = 10.0;
const CHIP_TOP: f32 = 4.0;
/// The gap to the seek bar is wider than this.
const ROOM: f32 = 4.0;

type Paragraph = <Renderer as text::Renderer>::Paragraph;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// Wraps down to this height.
    Wraps(f32),
    /// Stays one line.
    Cut,
    /// One line on a plate of this color.
    Chip(Color),
}

#[derive(Debug, Clone, Copy)]
pub struct Line<'a> {
    content: &'a str,
    font: Font,
    thai: Font,
    size: f32,
    color: Color,
    fit: Fit,
}

impl<'a> Line<'a> {
    pub fn new(
        theme: &deskshell_ui::Theme,
        content: &'a str,
        tone: Tone,
        weight: Weight,
        size: f32,
        fit: Fit,
    ) -> Self {
        Self {
            content,
            font: theme.font(weight),
            thai: theme.thai_font(weight),
            size,
            color: theme.tone(tone),
            fit,
        }
    }

    fn text<C>(&self, content: C, width: f32) -> text::Text<C, Font> {
        let (bounds, wrapping) = match self.fit {
            Fit::Wraps(height) => (Size::new(width, height), Wrapping::default()),
            Fit::Cut => (Size::new(width, f32::INFINITY), Wrapping::None),
            Fit::Chip(_) => (
                Size::new((width - 2.0 * CHIP_PAD).max(0.0), CHIP_HEIGHT),
                Wrapping::None,
            ),
        };
        text::Text {
            content,
            bounds,
            size: Pixels(self.size),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Default,
            align_y: iced::alignment::Vertical::Top,
            shaping: Shaping::Advanced,
            wrapping,
        }
    }

    fn shape(&self, width: f32) -> Paragraph {
        let spans: Vec<Span<'_, (), Font>> = thai_runs(self.content)
            .map(|(run, thai)| {
                let span = Span::new(run);
                if thai { span.font(self.thai) } else { span }
            })
            .collect();
        Paragraph::with_spans(self.text(spans.as_slice(), width))
    }

    fn place(&self, paragraph: Paragraph, top: f32, width: f32) -> Placed {
        let text = paragraph.min_bounds();
        let (bounds, at) = match self.fit {
            Fit::Wraps(height) => (
                Rectangle::new(
                    Point::new(0.0, top),
                    Size::new(text.width.min(width), text.height.min(height)),
                ),
                Point::new(0.0, top),
            ),
            Fit::Cut => (
                Rectangle::new(
                    Point::new(0.0, top),
                    Size::new(width, text.height),
                ),
                Point::new(0.0, top),
            ),
            Fit::Chip(_) => {
                let top = top + CHIP_TOP;
                let wide = (text.width + 2.0 * CHIP_PAD).min(width);
                (
                    Rectangle::new(Point::new(0.0, top), Size::new(wide, CHIP_HEIGHT)),
                    Point::new(CHIP_PAD, top + (CHIP_HEIGHT - text.height) / 2.0),
                )
            }
        };
        Placed { paragraph, at, bounds, color: self.color, fit: self.fit }
    }
}

/// A line as laid out, from the top left corner of the column.
#[derive(Debug, Clone)]
struct Placed {
    paragraph: Paragraph,
    at: Point,
    bounds: Rectangle,
    color: Color,
    fit: Fit,
}

impl Placed {
    fn bottom(&self) -> f32 {
        self.bounds.y + self.bounds.height
    }

    fn lines(&self) -> impl Iterator<Item = &str> {
        self.paragraph
            .buffer()
            .lines
            .iter()
            .map(|line| line.text())
    }

    fn shift(&mut self, down: f32) {
        self.at.y += down;
        self.bounds.y += down;
    }

    fn draw(&self, renderer: &mut Renderer, origin: Vector, opacity: f32, viewport: &Rectangle) {
        let bounds = self.bounds + origin;
        if opacity == 0.0 || !bounds.intersects(viewport) {
            return;
        }
        // Thai marks reach above and below their line, so one line is cut at its sides only.
        let clip = match self.fit {
            Fit::Wraps(_) => {
                Rectangle { y: viewport.y, height: bounds.y + bounds.height - viewport.y, ..bounds }
            }
            Fit::Cut => Rectangle { y: viewport.y, height: viewport.height, ..bounds },
            Fit::Chip(plate) => {
                container::draw_background(
                    renderer,
                    &container::Style {
                        background: Some(Background::Color(dim(plate, opacity))),
                        border: Border { radius: (CHIP_HEIGHT / 2.0).into(), ..Border::default() },
                        ..container::Style::default()
                    },
                    bounds,
                );
                *viewport
            }
        };
        if let Some(clip) = clip.intersection(viewport) {
            renderer.fill_paragraph(
                &self.paragraph,
                self.at + origin,
                dim(self.color, opacity),
                clip,
            );
        }
    }
}

#[derive(Debug, Default)]
struct Slot {
    content: String,
    changed: bool,
    placed: Option<Placed>,
    /// When `placed` starts to fade in.
    enter: Option<Instant>,
    /// The line it takes the place of, and when that one started to fade out.
    old: Option<(Placed, Instant)>,
    /// The last change, for as long as a whole fade takes.
    turned: Option<Instant>,
}

impl Slot {
    fn shown(&self, at: Instant) -> f32 {
        self.enter.map_or(1.0, |start| {
            progress(at, start, motion::length(IN))
        })
    }

    fn rest(&mut self) {
        self.enter = None;
        self.old = None;
        self.turned = None;
    }

    fn release(&mut self, now: Instant) {
        if self.shown(now) >= 1.0 {
            self.enter = None;
        }
        if self
            .old
            .as_ref()
            .is_some_and(|(_, start)| left(*start, now) <= 0.0)
        {
            self.old = None;
        }
        if self
            .turned
            .is_some_and(|start| progress(now, start, motion::length(motion::TRAVEL)) >= 1.0)
        {
            self.turned = None;
        }
    }

    /// Before `line` takes the place of `placed`. `frame` is when it was last drawn.
    fn turn(&mut self, line: Option<&Placed>, quick: bool, frame: Instant, now: Instant) {
        self.turned = Some(now);
        if let Some(line) = line
            && let Some((_, start)) = self
                .old
                .take_if(|(old, _)| old.at == line.at && old.lines().eq(line.lines()))
        {
            self.enter = Some(back(now, IN, left(start, frame)));
            return;
        }
        let shown = self.shown(frame);
        if let Some(before) = self.placed.take() {
            if quick && line.is_some() {
                return;
            }
            if !quick && shown > 0.0 {
                self.old = Some((before, back(now, OUT, 1.0 - shown)));
            }
        }
        self.enter = line.is_some().then_some(now);
    }

    /// The shaped text of `line`, and whether it had to be shaped again.
    fn paragraph(&self, line: &Line<'_>, width: f32) -> (Paragraph, bool) {
        let Some(placed) = self
            .placed
            .as_ref()
            .filter(|_| !self.changed)
        else {
            return (line.shape(width), true);
        };
        match placed
            .paragraph
            .compare(line.text((), width))
        {
            Difference::None => (placed.paragraph.clone(), false),
            Difference::Bounds | Difference::Shape => (line.shape(width), true),
        }
    }
}

fn left(start: Instant, at: Instant) -> f32 {
    1.0 - progress(at, start, motion::length(OUT))
}

/// When a fade of this length that has come this far now would have started.
fn back(now: Instant, length: Duration, part: f32) -> Instant {
    now.checked_sub(motion::length(length).mul_f32(part))
        .unwrap_or(now)
}

#[derive(Debug)]
struct State<const N: usize> {
    gate: Gate,
    frame: Instant,
    /// A change that waits for its layout, and whether it plays.
    pending: Option<(Instant, bool)>,
    width: f32,
    slots: [Slot; N],
}

impl<const N: usize> State<N> {
    fn moving(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.enter.is_some() || slot.old.is_some())
    }

    fn rest(&mut self) {
        self.slots
            .iter_mut()
            .for_each(Slot::rest);
    }

    fn release(&mut self, now: Instant) {
        for slot in &mut self.slots {
            slot.release(now);
        }
    }

    fn sync(&mut self, texts: &Texts<'_, N>, now: Instant) {
        let seen = self
            .gate
            .look(texts.player, texts.on_other, now);
        if seen.ended {
            self.rest();
        }
        self.release(now);
        let mut changed = false;
        for (slot, line) in self.slots.iter_mut().zip(&texts.lines) {
            let content = line.map_or("", |line| line.content);
            if slot.content != content || slot.placed.is_some() != line.is_some() {
                content.clone_into(&mut slot.content);
                slot.changed = true;
                changed = true;
            }
        }
        if changed {
            self.pending = Some((now, seen.plays));
        }
    }

    /// A line that keeps its text and its place stays as it is. Every other line fades out where
    /// it was, and only when all of those are gone do the new ones fade in. A line that comes
    /// back before its fade ended goes on from its opacity.
    fn turn(&mut self, lines: [Option<Placed>; N], now: Instant) {
        // Quick changes that each faded out would never let a text be read, so lines jump and keep
        // their opacity. While old lines show, all that shows is at its old place and can fade out.
        let quick = self
            .slots
            .iter()
            .all(|slot| slot.old.is_none())
            && self
                .slots
                .iter()
                .any(|slot| slot.enter.is_some() || slot.turned.is_some());
        for (slot, line) in self.slots.iter_mut().zip(lines) {
            let stays = !slot.changed
                && match (&slot.placed, &line) {
                    (Some(before), Some(line)) => before.at == line.at,
                    (None, None) => true,
                    _ => false,
                };
            if !stays {
                slot.turn(line.as_ref(), quick, self.frame, now);
            }
            slot.placed = line;
        }
        let gone = self
            .slots
            .iter()
            .filter_map(|slot| slot.old.as_ref())
            .map(|(_, start)| *start + motion::length(OUT))
            .max();
        for slot in &mut self.slots {
            if let Some(enter) = slot.enter
                && slot.shown(self.frame) == 0.0
            {
                slot.enter = Some(gone.unwrap_or(enter.min(now)));
            }
        }
    }
}

pub struct Texts<'a, const N: usize> {
    pub lines: [Option<Line<'a>>; N],
    /// The column sits in the middle of at least this height.
    pub min_height: f32,
    pub player: &'a str,
    pub on_other: Other,
}

impl<Message, const N: usize> Widget<Message, Theme, Renderer> for Texts<'_, N> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State<N>>()
    }

    fn state(&self) -> tree::State {
        let mut state = State {
            gate: Gate::new(self.player),
            frame: clock::now(),
            pending: None,
            width: 0.0,
            slots: array::from_fn(|_| Slot::default()),
        };
        state.sync(self, clock::now());
        tree::State::new(state)
    }

    fn diff(&self, tree: &mut Tree) {
        tree.state
            .downcast_mut::<State<N>>()
            .sync(self, clock::now());
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State<N>>();
        let width = limits.max().width;
        let mut reshaped = mem::replace(&mut state.width, width) != width;
        let mut height = 0.0;
        let mut gap = 0.0;
        let mut lines: [Option<Placed>; N] = array::from_fn(|_| None);
        for ((line, slot), placed) in self
            .lines
            .iter()
            .zip(&state.slots)
            .zip(&mut lines)
        {
            let Some(line) = line else { continue };
            let (paragraph, new) = slot.paragraph(line, width);
            reshaped |= new && !slot.changed;
            let line = line.place(paragraph, height + gap, width);
            height = line.bottom();
            gap = SPACING;
            *placed = Some(line);
        }
        let size = Size::new(width, height.max(self.min_height));
        for line in lines.iter_mut().flatten() {
            line.shift((size.height - height) / 2.0);
        }

        let moved = state
            .slots
            .iter()
            .zip(&lines)
            .any(|(slot, line)| {
                slot.placed.as_ref().map(|line| line.at) != line.as_ref().map(|line| line.at)
            });
        match state.pending.take() {
            // Text laid out for another width or font is of no use as a start.
            Some((now, true)) if !reshaped => state.turn(lines, now),
            pending => {
                if pending.is_some() || reshaped || moved {
                    state.rest();
                }
                for (slot, line) in state.slots.iter_mut().zip(lines) {
                    slot.placed = line;
                }
            }
        }
        for slot in &mut state.slots {
            slot.changed = false;
        }
        layout::Node::new(size)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<State<N>>();
            state.frame = *now;
            state.release(*now);
            if state.moving() {
                shell.request_redraw();
            }
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State<N>>();
        let bounds = layout.bounds();
        let origin = bounds.position() - Point::ORIGIN;
        for slot in &state.slots {
            // What is below the column moves at once, so in a lower one an old line that would
            // lie over it does not show.
            if let Some((old, start)) = &slot.old
                && old.bottom() <= bounds.height + ROOM
            {
                old.draw(
                    renderer,
                    origin,
                    left(*start, state.frame),
                    viewport,
                );
            }
            if let Some(line) = &slot.placed {
                line.draw(
                    renderer,
                    origin,
                    slot.shown(state.frame),
                    viewport,
                );
            }
        }
    }
}

impl<'a, Message: 'a, const N: usize> From<Texts<'a, N>> for Element<'a, Message> {
    fn from(texts: Texts<'a, N>) -> Self {
        Element::new(texts)
    }
}

#[cfg(test)]
mod tests {
    use deskshell_ui::fonts;
    use iced::advanced::renderer::Headless;
    use iced_test::futures::futures::executor::block_on;

    use super::*;

    const MS: Duration = Duration::from_millis(1);
    /// Title and artist. Two titles take three lines.
    const TRACKS: [(&str, Option<&str>); 6] = [
        ("Evening Drive", Some("Sample Artist")),
        ("Morning Coffee", Some("Sample Artist")),
        ("Morning Coffee", None),
        ("Night Ferry", Some("Third Quartet")),
        (
            "A Much Longer Title That Needs All Of The Three Lines It Can Get Before The Last One \
             Is Cut Off",
            Some("Sample Artist"),
        ),
        (
            "Another Title That Takes The Same Three Lines As The Other One Does And Is Cut Off \
             In The Same Way",
            None,
        ),
    ];

    struct Rig {
        theme: deskshell_ui::Theme,
        renderer: Renderer,
        tree: Tree,
    }

    impl Rig {
        fn new() -> Self {
            let renderer = block_on(<Renderer as Headless>::new(
                fonts::PLEX,
                Pixels(16.0),
                Some("tiny-skia"),
            ))
            .expect("a tiny-skia renderer");
            Self { theme: deskshell_ui::Theme::default(), renderer, tree: Tree::empty() }
        }

        /// At rest on this track at `now`.
        fn open(&mut self, track: usize, now: Instant) {
            let opened = now - Duration::from_secs(1);
            let texts = texts(&self.theme, track);
            self.tree = clock::at(opened, || {
                Tree::new(&texts as &dyn Widget<(), Theme, Renderer>)
            });
            self.show(track, opened);
            self.frame(now);
        }

        fn show(&mut self, track: usize, now: Instant) {
            let mut texts = texts(&self.theme, track);
            let texts: &mut dyn Widget<(), Theme, Renderer> = &mut texts;
            clock::at(now, || texts.diff(&mut self.tree));
            let limits = layout::Limits::new(Size::ZERO, Size::new(336.0, 400.0));
            texts.layout(&mut self.tree, &self.renderer, &limits);
        }

        fn frame(&mut self, now: Instant) {
            let state = self
                .tree
                .state
                .downcast_mut::<State<3>>();
            state.frame = now;
            state.release(now);
        }

        /// The boxes of what the last frame shows.
        fn boxes(&self) -> impl Iterator<Item = Rectangle> {
            let state = self
                .tree
                .state
                .downcast_ref::<State<3>>();
            state.slots.iter().flat_map(|slot| {
                let old = slot
                    .old
                    .as_ref()
                    .filter(|(_, start)| left(*start, state.frame) > 0.0)
                    .map(|(old, _)| old.bounds);
                let new = slot
                    .placed
                    .as_ref()
                    .filter(|_| slot.shown(state.frame) > 0.0)
                    .map(|line| line.bounds);
                old.into_iter().chain(new)
            })
        }
    }

    fn texts(theme: &deskshell_ui::Theme, track: usize) -> Texts<'static, 3> {
        let (title, artist) = TRACKS[track];
        let line = |content, size, fit| {
            Line::new(
                theme,
                content,
                Tone::Primary,
                Weight::Normal,
                size,
                fit,
            )
        };
        Texts {
            lines: [
                Some(line(title, 17.0, Fit::Wraps(66.3))),
                artist.map(|artist| line(artist, 14.0, Fit::Cut)),
                Some(line(
                    "Music Player",
                    12.0,
                    Fit::Chip(Color::BLACK),
                )),
            ],
            min_height: 96.0,
            player: "a",
            on_other: Other::Fades,
        }
    }

    #[test]
    fn no_two_lines_ever_show_in_one_place() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let start = Instant::now();
        let mut rig = Rig::new();
        let count = TRACKS.len();
        for gaps in [[45, 45], [45, 60], [80, 30], [90, 60], [155, 155]] {
            for n in 0..count.pow(4) {
                let tracks = [1, count, count.pow(2), count.pow(3)].map(|unit| n / unit % count);
                rig.open(tracks[0], start);
                let mut now = start;
                for (track, gap) in tracks[1..]
                    .iter()
                    .zip([gaps[0], gaps[1], 320])
                {
                    rig.show(*track, now);
                    for _ in 0..gap / 5 {
                        rig.frame(now);
                        let boxes: Vec<Rectangle> = rig.boxes().collect();
                        for (i, one) in boxes.iter().enumerate() {
                            for other in &boxes[i + 1..] {
                                assert!(
                                    !one.intersects(other),
                                    "{one:?} and {other:?}, {:?} after the start of {tracks:?} \
                                     with {gaps:?}",
                                    now - start
                                );
                            }
                        }
                        now += 5 * MS;
                    }
                }
                rig.frame(now);
                let state = rig
                    .tree
                    .state
                    .downcast_ref::<State<3>>();
                assert!(!state.moving(), "{tracks:?} never rest");
            }
        }
    }
}
