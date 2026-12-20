//! The pick surface: the frozen frame under a crosshair, and the loupe beside the pointer.

use deskshell_core::screenshot::loupe_position;
use deskshell_core::screenshot::pixels::{LOUPE, LOUPE_CENTER, Loupe, Rgb};
use deskshell_ui::Theme as UiTheme;
use deskshell_ui::theme::dim;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell};
use iced::font::Weight;
use iced::widget::text::Wrapping;
use iced::widget::{Space, column, container, row, text};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Length, Point, Rectangle, Size, Theme,
    Vector, mouse,
};

use super::Message;

const CELL: f32 = 10.0;
const EDGE: f32 = 1.0;
const GRID: f32 = LOUPE as f32 * CELL + 2.0 * EDGE;
const SWATCH: f32 = 16.0;
const LABEL_HEIGHT: f32 = 30.0;

pub struct Picker<'a> {
    frame: Element<'a, Message>,
    loupe: Option<Element<'a, Message>>,
    pointer: (f32, f32),
    known: Option<(f32, f32)>,
}

#[derive(Debug, Default)]
struct State {
    reported: Option<Size>,
}

impl<'a> Picker<'a> {
    pub fn new(
        frame: impl Into<Element<'a, Message>>,
        loupe: Option<Element<'a, Message>>,
        pointer: (f32, f32),
        known: Option<(f32, f32)>,
    ) -> Self {
        Self { frame: frame.into(), loupe, pointer, known }
    }
}

impl Widget<Message, Theme, iced::Renderer> for Picker<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        std::iter::once(Tree::new(&self.frame))
            .chain(self.loupe.as_ref().map(Tree::new))
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        match &self.loupe {
            Some(loupe) => tree.diff_children(&[&self.frame, loupe]),
            None => tree.diff_children(&[&self.frame]),
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(Length::Fill, Length::Fill, Size::ZERO);
        let frame = self.frame.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(size, size),
        );
        let mut nodes = vec![frame];
        if let Some(loupe) = &mut self.loupe {
            let node = loupe.as_widget_mut().layout(
                &mut tree.children[1],
                renderer,
                &layout::Limits::new(Size::ZERO, size),
            );
            let (x, y) = loupe_position(
                (
                    f64::from(self.pointer.0),
                    f64::from(self.pointer.1),
                ),
                (
                    f64::from(node.size().width),
                    f64::from(node.size().height),
                ),
                (f64::from(size.width), f64::from(size.height)),
            );
            nodes.push(node.move_to(Point::new(x as f32, y as f32)));
        }
        layout::Node::with_children(size, nodes)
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
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let size = bounds.size();
        if self.known != Some((size.width, size.height)) && state.reported != Some(size) {
            state.reported = Some(size);
            shell.publish(Message::Resized(size.width, size.height));
        }
        let origin = Vector::new(bounds.x, bounds.y);
        match event {
            Event::Mouse(mouse::Event::CursorEntered) => {
                if let Some(point) = cursor.position() {
                    let point = point - origin;
                    shell.publish(Message::Hover(point.x, point.y));
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let point = *position - origin;
                shell.publish(Message::Hover(point.x, point.y));
            }
            Event::Mouse(mouse::Event::CursorLeft) => shell.publish(Message::Leave),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(point) = cursor.position_over(bounds) {
                    let point = point - origin;
                    shell.publish(Message::Press(point.x, point.y));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
                if cursor.is_over(bounds) =>
            {
                shell.publish(Message::RightPress);
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let mut children = layout.children();
        let Some(frame_layout) = children.next() else {
            return;
        };
        self.frame.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            frame_layout,
            cursor,
            viewport,
        );
        let (Some(loupe), Some(loupe_layout)) = (&self.loupe, children.next()) else {
            return;
        };
        // A layer of its own, because the renderer draws images above quads in one layer.
        renderer.with_layer(*viewport, |renderer| {
            loupe.as_widget().draw(
                &tree.children[1],
                renderer,
                theme,
                style,
                loupe_layout,
                cursor,
                viewport,
            );
        });
    }
}

impl<'a> From<Picker<'a>> for Element<'a, Message> {
    fn from(picker: Picker<'a>) -> Self {
        Element::new(picker)
    }
}

pub fn loupe<'a>(theme: &UiTheme, pixels: &'a Loupe, hex: &'a str) -> Element<'a, Message> {
    let colors = &theme.colors;
    let center = pixels[LOUPE_CENTER];
    let edge = colors.container_high;
    let swatch_color = center.map_or(Color::TRANSPARENT, color);
    let swatch = container(Space::new())
        .width(SWATCH)
        .height(SWATCH)
        .style(move |_| container::Style {
            background: Some(Background::Color(swatch_color)),
            border: Border { color: edge, width: 1.0, radius: 4.0.into() },
            ..container::Style::default()
        });
    let background = dim(colors.solid, 0.9);
    let label = container(
        row![
            swatch,
            text(hex)
                .font(theme.font(Weight::Bold))
                .size(13)
                .color(colors.text_primary)
                .wrapping(Wrapping::None),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([0, 10])
    .height(LABEL_HEIGHT)
    .center_y(LABEL_HEIGHT)
    .style(move |_| container::Style {
        background: Some(Background::Color(background)),
        border: Border { color: edge, width: 1.0, radius: (LABEL_HEIGHT / 2.0).into() },
        ..container::Style::default()
    });
    column![Grid { pixels, edge }, label]
        .spacing(6)
        .align_x(Alignment::Center)
        .into()
}

fn color(rgb: Rgb) -> Color {
    Color::from_rgb8(rgb.r, rgb.g, rgb.b)
}

/// A light center pixel gets a dark outline, so the outline shows on any color.
fn outline_for(rgb: Option<Rgb>) -> Color {
    let light = rgb.is_some_and(|rgb| {
        u32::from(rgb.r) * 299 + u32::from(rgb.g) * 587 + u32::from(rgb.b) * 114 > 128_000
    });
    if light { Color::BLACK } else { Color::WHITE }
}

struct Grid<'a> {
    pixels: &'a Loupe,
    edge: Color,
}

impl Widget<Message, Theme, iced::Renderer> for Grid<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(GRID), Length::Fixed(GRID))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(Size::new(GRID, GRID))
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let left = bounds.x + EDGE;
        let top = bounds.y + EDGE;
        let cell = |index: usize| Rectangle {
            x: left + (index % LOUPE) as f32 * CELL,
            y: top + (index / LOUPE) as f32 * CELL,
            width: CELL,
            height: CELL,
        };
        for (index, pixel) in self.pixels.iter().enumerate() {
            if let Some(rgb) = pixel {
                renderer.fill_quad(
                    Quad { bounds: cell(index), ..Quad::default() },
                    color(*rgb),
                );
            }
        }
        let line = Background::Color(Color { a: 0.25, ..Color::BLACK });
        let side = LOUPE as f32 * CELL;
        for step in 1..LOUPE {
            let at = step as f32 * CELL;
            for bounds in [
                Rectangle { x: left + at, y: top, width: 1.0, height: side },
                Rectangle { x: left, y: top + at, width: side, height: 1.0 },
            ] {
                renderer.fill_quad(Quad { bounds, ..Quad::default() }, line);
            }
        }
        renderer.fill_quad(
            Quad {
                bounds,
                border: Border { color: self.edge, width: EDGE, radius: 0.0.into() },
                ..Quad::default()
            },
            Background::Color(Color::TRANSPARENT),
        );
        let center = self.pixels[LOUPE_CENTER];
        renderer.fill_quad(
            Quad {
                bounds: cell(LOUPE_CENTER),
                border: Border { color: outline_for(center), width: 1.0, radius: 0.0.into() },
                ..Quad::default()
            },
            Background::Color(Color::TRANSPARENT),
        );
    }
}

impl<'a> From<Grid<'a>> for Element<'a, Message> {
    fn from(grid: Grid<'a>) -> Self {
        Element::new(grid)
    }
}
