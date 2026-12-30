//! One line of text that ends with an ellipsis where its place is too narrow.

use iced::advanced::layout::{self, Layout};
use iced::advanced::text::{self, Hit, LineHeight, Paragraph as _, Shaping, Wrapping, paragraph};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{mouse, renderer};
use iced::alignment::Vertical;
use iced::{Color, Element, Font, Length, Point, Rectangle, Size};

use super::view::PLEX;

const END: &str = "…";

type Paragraph = <iced::Renderer as text::Renderer>::Paragraph;

pub struct Cut<'a> {
    content: &'a str,
    font: Font,
    size: f32,
    color: Color,
}

impl<'a> Cut<'a> {
    pub fn new(content: &'a str, font: Font, size: f32, color: Color) -> Self {
        Self { content, font, size, color }
    }

    fn text<'b>(&self, content: &'b str) -> text::Text<&'b str, Font> {
        text::Text {
            content,
            bounds: Size::INFINITE,
            size: self.size.into(),
            line_height: LineHeight::Relative(PLEX),
            font: self.font,
            align_x: text::Alignment::Left,
            align_y: Vertical::Top,
            shaping: Shaping::default(),
            wrapping: Wrapping::None,
        }
    }

    fn fit(&self, shown: &mut paragraph::Plain<Paragraph>, width: f32) {
        shown.update(self.text(self.content));
        if shown.min_width() <= width {
            return;
        }
        let end = Paragraph::with_text(self.text(END)).min_width();
        let last = Point::new((width - end).max(0.0), self.size / 2.0);
        let mut to = match shown.raw().hit_test(last) {
            Some(Hit::CharOffset(at)) => at,
            None => 0,
        };
        loop {
            to = self.content.floor_char_boundary(to);
            let cut = format!("{}{END}", self.content[..to].trim_end());
            shown.update(self.text(&cut));
            if to == 0 || shown.min_width() <= width {
                return;
            }
            to -= 1;
        }
    }
}

#[derive(Default)]
struct State {
    content: String,
    place: Option<(f32, f32, Font)>,
    shown: paragraph::Plain<Paragraph>,
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for Cut<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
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
        let width = limits.max().width;
        let place = Some((width, self.size, self.font));
        if state.place != place || state.content != self.content {
            self.fit(&mut state.shown, width);
            state.place = place;
            self.content
                .clone_into(&mut state.content);
        }
        layout::Node::new(Size::new(width, state.shown.min_height()))
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_ref::<State>();
        operation.text(None, layout.bounds(), state.shown.content());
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
        let state = tree.state.downcast_ref::<State>();
        text::Renderer::fill_paragraph(
            renderer,
            state.shown.raw(),
            layout.bounds().position(),
            self.color,
            *viewport,
        );
    }
}

impl<'a, M: 'a> From<Cut<'a>> for Element<'a, M> {
    fn from(cut: Cut<'a>) -> Self {
        Self::new(cut)
    }
}
