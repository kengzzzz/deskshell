//! Content that keeps its natural length in a box that grows or shrinks around it.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Renderer as _, Shell, overlay, renderer};
use iced::{Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector, mouse};

use super::axis::{Axis, inside};

pub struct Uncover<'a, Message> {
    axis: Axis,
    content: Element<'a, Message>,
}

pub fn uncover_x<'a, Message>(content: impl Into<Element<'a, Message>>) -> Uncover<'a, Message> {
    Uncover { axis: Axis::X, content: content.into() }
}

pub fn uncover_y<'a, Message>(content: impl Into<Element<'a, Message>>) -> Uncover<'a, Message> {
    Uncover { axis: Axis::Y, content: content.into() }
}

impl<Message> Uncover<'_, Message> {
    /// The visible part, or `None` when nothing is cut.
    fn cut(&self, layout: Layout<'_>, viewport: &Rectangle) -> Option<Rectangle> {
        let bounds = layout.bounds();
        let length = self.axis.main(bounds.size());
        let natural = layout
            .children()
            .next()
            .map_or(0.0, |content| {
                self.axis.main(content.bounds().size())
            });
        (natural > length).then(|| self.axis.slab(bounds, length, viewport))
    }

    fn cursor(
        &self,
        layout: Layout<'_>,
        viewport: &Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Cursor {
        match self.cut(layout, viewport) {
            Some(visible) => inside(cursor, visible),
            None => cursor,
        }
    }
}

impl<Message> Widget<Message, Theme, Renderer> for Uncover<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        let size = self.content.as_widget().size();
        self.axis
            .size(Length::Shrink, self.axis.cross(size))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let content = self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &self.axis.natural(limits),
        );
        let size = content.size();
        let length = self
            .axis
            .main(size)
            .min(self.axis.main(limits.max()))
            .max(self.axis.main(limits.min()));
        layout::Node::with_children(
            self.axis
                .size(length, self.axis.cross(size)),
            vec![content],
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(content) = layout.children().next() {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                content,
                renderer,
                operation,
            );
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let cursor = self.cursor(layout, viewport, cursor);
        if let Some(content) = layout.children().next() {
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                content,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let cursor = self.cursor(layout, viewport, cursor);
        layout
            .children()
            .next()
            .map_or_else(mouse::Interaction::default, |content| {
                self.content
                    .as_widget()
                    .mouse_interaction(
                        &tree.children[0],
                        content,
                        cursor,
                        viewport,
                        renderer,
                    )
            })
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let Some(content) = layout.children().next() else {
            return;
        };
        let draw = |renderer: &mut Renderer, cursor, viewport: &Rectangle| {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                content,
                cursor,
                viewport,
            );
        };
        match self.cut(layout, viewport) {
            None => draw(renderer, cursor, viewport),
            // A viewport alone clips texts and images but no quads.
            Some(visible) => {
                if let Some(clip) = visible.intersection(viewport) {
                    renderer.with_layer(clip, |renderer| {
                        draw(renderer, inside(cursor, clip), &clip);
                    });
                }
            }
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let content = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            content,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<Uncover<'a, Message>> for Element<'a, Message> {
    fn from(uncover: Uncover<'a, Message>) -> Self {
        Element::new(uncover)
    }
}
