//! The rows of a diff. It draws only the visible ones and tells which ones a frame has drawn.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;

use deskshell_pacman::review::{FileChange, Row};
use deskshell_ui::Theme;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::text::{self, LineHeight, Paragraph as _, Renderer as _, Shaping, Wrapping};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::alignment::Vertical;
use iced::font::Weight;
use iced::{
    Background, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Size, mouse,
    window,
};

use super::document::{At, Document, Line, Piece, place, text_of};
use super::{Message, grouped};

pub const ROW: f32 = 20.0;
const SIZE: f32 = 12.0;
const SIGN: f32 = 22.0;
const RIGHT: f32 = 10.0;
/// Every printable ASCII character fits in a cell, also in a font that is not monospaced.
const WIDE: &str = "WWWWWWWWWW@@@@@@@@@@";
const RADIUS: f32 = 4.0;
/// Half a pixel for a scroll offset between two rows.
const SLACK: f32 = 0.5;

/// What a frame has drawn of a document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Of the document.
    pub version: u64,
    pub top: f32,
    pub height: f32,
}

impl Place {
    pub fn shows(&self, row: usize) -> bool {
        let y = row as f32 * ROW;
        y >= self.top - SLACK && y + ROW <= self.top + self.height + SLACK
    }
}

type Paragraph = <iced::Renderer as text::Renderer>::Paragraph;

pub struct Diff<'a> {
    theme: &'a Theme,
    changes: &'a [FileChange],
    document: &'a Document,
    showing: u64,
}

impl<'a> Diff<'a> {
    pub fn new(
        theme: &'a Theme,
        changes: &'a [FileChange],
        document: &'a Document,
        showing: u64,
    ) -> Self {
        Self { theme, changes, document, showing }
    }

    fn place(&self, bounds: Rectangle, viewport: &Rectangle) -> Place {
        Place {
            version: self.document.version(),
            top: viewport.y - bounds.y,
            height: viewport.height,
        }
    }

    fn fold_at(&self, y: f32) -> Option<(u32, u32)> {
        let line = self
            .document
            .lines()
            .get((y >= 0.0).then_some((y / ROW) as usize)?)?;
        self.fold(line)
            .map(|(row, _)| (line.file, row))
    }

    fn fold(&self, line: &Line) -> Option<(u32, usize)> {
        let At::Row(row) = line.at else {
            return None;
        };
        match self
            .changes
            .get(line.file as usize)?
            .rows
            .get(row as usize)?
        {
            Row::Folded { lines, .. } => Some((row, *lines)),
            _ => None,
        }
    }

    fn look(&self, line: &Line) -> Look {
        let colors = &self.theme.colors;
        let plain = |ink| Look { ground: None, sign: "", mark: ink, ink };
        let At::Row(row) = line.at else {
            return match line.at {
                At::Header => {
                    Look { ground: Some(colors.container_high), ..plain(colors.text_primary) }
                }
                _ => plain(colors.text_secondary),
            };
        };
        let row = self
            .changes
            .get(line.file as usize)
            .and_then(|change| change.rows.get(row as usize));
        match row {
            Some(Row::Added(_)) => Look {
                ground: Some(colors.success_container),
                sign: "+",
                mark: colors.success,
                ink: colors.text_primary,
            },
            Some(Row::Removed(_)) => Look {
                ground: Some(colors.danger_container),
                sign: "-",
                mark: colors.danger,
                ink: colors.text_primary,
            },
            Some(Row::Note(_)) => Look { sign: "!", ..plain(colors.info) },
            Some(Row::Folded { .. }) => {
                Look { ground: Some(colors.container), ..plain(colors.text_muted) }
            }
            _ => plain(colors.text_secondary),
        }
    }

    fn write(&self, line: &Line, cell: f32, width: f32, buffer: &mut String) -> Vec<Text> {
        let colors = &self.theme.colors;
        let look = self.look(line);
        let mono = Font::with_name(self.theme.fonts.mono);
        let mut out = Vec::with_capacity(4);
        if let Some((_, lines)) = self.fold(line) {
            buffer.clear();
            grouped(lines, buffer);
            buffer.push_str(if lines == 1 { " unchanged line" } else { " unchanged lines" });
            out.push(Text::new(
                buffer,
                self.theme.font(Weight::Normal),
                SIGN,
                look.ink,
                None,
            ));
            return out;
        }
        let Some(content) = text_of(self.changes, line) else {
            return out;
        };
        let (from, to) = (line.from as usize, line.to as usize);
        if from == 0 && !look.sign.is_empty() {
            out.push(Text::new(look.sign, mono, 8.0, look.mark, None));
        }
        let header = line.at == At::Header;
        let left = if header { 8.0 } else { SIGN };
        let font = if header { Font { weight: Weight::Bold, ..mono } } else { mono };
        let Some(row) = content.get(from..to) else {
            return out;
        };
        let text = content
            .trim_end_matches([' ', '\t'])
            .len();
        place(row, to >= text, |column, cells, piece| {
            let x = left + column as f32 * cell;
            let ground = Some(cells as f32 * cell);
            out.push(match piece {
                Piece::Plain(run) => Text::new(run, font, x, look.ink, None),
                Piece::Marked(run) => Text::new(run, font, x, colors.warning, ground),
                Piece::Code(c) => {
                    buffer.clear();
                    let _ = write!(buffer, "U+{:04X}", u32::from(c));
                    Text::new(buffer, mono, x, colors.warning, ground)
                }
            });
        });
        if header
            && from == 0
            && let Some(change) = self.changes.get(line.file as usize)
        {
            let mut right = width - RIGHT;
            for (sign, count, ink) in
                [('-', change.removed, colors.danger), ('+', change.added, colors.success)]
            {
                buffer.clear();
                buffer.push(sign);
                grouped(count, buffer);
                let mut text = Text::new(buffer, mono, 0.0, ink, None);
                right -= text.paragraph.min_width();
                text.x = right;
                right -= cell;
                out.push(text);
            }
        }
        out
    }
}

struct Look {
    ground: Option<Color>,
    sign: &'static str,
    mark: Color,
    ink: Color,
}

struct Text {
    paragraph: Paragraph,
    x: f32,
    ink: Color,
    ground: Option<f32>,
}

impl Text {
    fn new(content: &str, font: Font, x: f32, ink: Color, ground: Option<f32>) -> Self {
        // `Basic` draws ASCII without the ligatures of a code font, so `!=` stays two characters.
        let shaping = if content.is_ascii() { Shaping::Basic } else { Shaping::Advanced };
        Self { paragraph: paragraph(content, font, shaping), x, ink, ground }
    }
}

fn paragraph(content: &str, font: Font, shaping: Shaping) -> Paragraph {
    Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITE,
        size: Pixels(SIZE),
        line_height: LineHeight::Absolute(Pixels(ROW)),
        font,
        align_x: text::Alignment::Left,
        align_y: Vertical::Top,
        shaping,
        wrapping: Wrapping::None,
    })
}

#[derive(Default)]
struct State {
    showing: u64,
    font: &'static str,
    cell: f32,
    asked: Option<usize>,
    pressed: Option<(u32, u32)>,
    /// Only a draw sets it. An event or a layout can be about a place that no frame shows.
    drawn: Cell<Option<Place>>,
    told: Option<Place>,
    rows: RefCell<Rows>,
}

/// The visible rows, kept from frame to frame.
#[derive(Default)]
struct Rows {
    version: u64,
    width: f32,
    kept: Vec<(usize, Vec<Text>)>,
    spare: Vec<(usize, Vec<Text>)>,
    buffer: String,
}

impl Widget<Message, iced::Theme, iced::Renderer> for Diff<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State { showing: self.showing, ..State::default() })
    }

    // What A approves must be what is drawn, so this does not rely on a new state for each showing.
    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.showing != self.showing {
            *state = State {
                showing: self.showing,
                font: state.font,
                cell: state.cell,
                ..State::default()
            };
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let family = self.theme.fonts.mono;
        if state.font != family {
            state.font = family;
            let widest = paragraph(
                WIDE,
                Font { weight: Weight::Bold, ..Font::with_name(family) },
                Shaping::Basic,
            );
            state.cell = (widest.min_width() / WIDE.len() as f32).max(1.0);
            state.rows.get_mut().kept.clear();
        }
        let height = self.document.lines().len() as f32 * ROW;
        layout::Node::new(Size::new(limits.max().width, height))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let drawn = state.drawn.get();
        if drawn != state.told {
            state.told = drawn;
            if let Some(place) = drawn {
                shell.publish(Message::Drawn { showing: self.showing, place });
            }
        }
        match event {
            Event::Window(window::Event::RedrawRequested(_)) => {
                let room = (bounds.width - SIGN - RIGHT) / state.cell;
                let columns = room.max(0.0) as usize;
                if columns != self.document.columns() && state.asked != Some(columns) {
                    state.asked = Some(columns);
                    shell.publish(Message::Columns(columns));
                    return;
                }
                // The frame after this one tells what this one draws.
                if drawn != Some(self.place(bounds, viewport)) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                state.pressed = cursor
                    .position_in(bounds)
                    .and_then(|at| self.fold_at(at.y));
                if state.pressed.is_some() {
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some((file, row)) = state.pressed.take()
                    && cursor
                        .position_in(bounds)
                        .and_then(|at| self.fold_at(at.y))
                        == Some((file, row))
                {
                    shell.publish(Message::Unfold { showing: self.showing, file, row });
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        state
            .drawn
            .set(Some(self.place(bounds, viewport)));
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let first = ((clip.y - bounds.y) / ROW) as usize;
        let last = ((clip.y + clip.height - bounds.y) / ROW).ceil() as usize;
        let last = last.min(self.document.lines().len());
        let mut rows = state.rows.borrow_mut();
        let Rows { version, width, kept, spare, buffer } = &mut *rows;
        if *version != self.document.version() || *width != bounds.width {
            *version = self.document.version();
            *width = bounds.width;
            kept.clear();
        }
        std::mem::swap(kept, spare);
        for index in first..last {
            let line = &self.document.lines()[index];
            let y = bounds.y + index as f32 * ROW;
            if let Some(ground) = self.look(line).ground {
                renderer.fill_quad(
                    Quad { bounds: Rectangle { y, height: ROW, ..bounds }, ..Quad::default() },
                    Background::Color(ground),
                );
            }
            let texts = match spare
                .iter_mut()
                .find(|(known, _)| *known == index)
            {
                Some((_, texts)) => std::mem::take(texts),
                None => self.write(line, state.cell, bounds.width, buffer),
            };
            for text in &texts {
                if let Some(width) = text.ground {
                    renderer.fill_quad(
                        Quad {
                            bounds: Rectangle {
                                x: bounds.x + text.x,
                                y: y + 2.0,
                                width,
                                height: ROW - 4.0,
                            },
                            border: Border { radius: RADIUS.into(), ..Border::default() },
                            ..Quad::default()
                        },
                        Background::Color(self.theme.colors.warning_container),
                    );
                }
                renderer.fill_paragraph(
                    &text.paragraph,
                    Point::new(bounds.x + text.x, y),
                    text.ink,
                    clip,
                );
            }
            kept.push((index, texts));
        }
        spare.clear();
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        match cursor
            .position_in(layout.bounds())
            .and_then(|at| self.fold_at(at.y))
        {
            Some(_) => mouse::Interaction::Pointer,
            None => mouse::Interaction::default(),
        }
    }
}

impl<'a> From<Diff<'a>> for Element<'a, Message> {
    fn from(diff: Diff<'a>) -> Self {
        Element::new(diff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_showing_drops_what_the_one_before_left() {
        let theme = Theme::default();
        let document = Document::default();
        let show = |showing| Diff::new(&theme, &[], &document, showing);
        let mut tree = Tree::new(&show(1) as &dyn Widget<_, _, _>);
        let leave = |tree: &mut Tree| {
            let state = tree.state.downcast_mut::<State>();
            state.asked = Some(80);
            state.pressed = Some((0, 3));
            let place = Place { version: 1, top: 0.0, height: ROW };
            state.drawn.set(Some(place));
            state
                .rows
                .get_mut()
                .kept
                .push((0, Vec::new()));
        };
        let left = |tree: &Tree| {
            let state = tree.state.downcast_ref::<State>();
            let rows = state.rows.borrow();
            (
                state.asked,
                state.pressed,
                state.drawn.get().is_some(),
                rows.kept.len(),
            )
        };
        leave(&mut tree);
        show(1).diff(&mut tree);
        assert_eq!(left(&tree), (Some(80), Some((0, 3)), true, 1));
        show(2).diff(&mut tree);
        assert_eq!(left(&tree), (None, None, false, 0));
    }
}
