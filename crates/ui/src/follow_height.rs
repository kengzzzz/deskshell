//! A box that follows its content's height on a spring and cuts the content at its edge.

use std::mem;
use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, overlay, renderer};
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse, window,
};

use crate::anim::Spring;

type Placed = (layout::Limits, layout::Node);

/// The content is at its final place at once and only the edge moves. The plate belongs to a
/// container around this box, which then gets its height from the same layout as the cut.
pub struct FollowHeight<'a, Message> {
    content: Element<'a, Message>,
    scale_factor: f32,
    inset: f32,
    still: bool,
    stop_on_reversal: bool,
    // Not a child of the box's node, so a frame that only moves the edge can keep it.
    placed: Option<Placed>,
    edge_only: bool,
}

pub fn follow_height<'a, Message>(
    content: impl Into<Element<'a, Message>>,
) -> FollowHeight<'a, Message> {
    FollowHeight {
        content: content.into(),
        scale_factor: 1.0,
        inset: 0.0,
        still: false,
        stop_on_reversal: false,
        placed: None,
        edge_only: false,
    }
}

impl<Message> FollowHeight<'_, Message> {
    /// The surface's, above 0. The edge moves by whole physical pixels.
    pub fn scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = scale_factor;
        self
    }

    /// Cuts this far above the edge while it moves, for a plate with round corners. Close to
    /// the end the cut runs out to the edge.
    pub fn inset(mut self, inset: f32) -> Self {
        self.inset = inset;
        self
    }

    /// A new height jumps, as one that comes with a new width always does.
    pub fn still(mut self, still: bool) -> Self {
        self.still = still;
        self
    }

    /// An edge that has to turn back starts from a stand, in place of slowing down first.
    pub fn stop_on_reversal(mut self, stop: bool) -> Self {
        self.stop_on_reversal = stop;
        self
    }
}

#[derive(Debug)]
struct State {
    edge: Spring,
    natural: f32,
    width: Option<f32>,
}

impl State {
    fn height(&self, scale_factor: f32) -> f32 {
        let height = self.edge.value();
        if self.edge.moving() { (height * scale_factor).round() / scale_factor } else { height }
    }

    fn follow(&mut self, now: Instant, scale_factor: f32, stop_on_reversal: bool) -> bool {
        if stop_on_reversal && self.natural != self.edge.target() {
            self.edge.settle(now, scale_factor);
            if self.edge.velocity() * (self.natural - self.edge.value()) < 0.0 {
                self.edge = Spring::new(self.edge.value());
            }
        }
        self.edge.set(self.natural, now);
        self.edge.settle(now, scale_factor)
    }
}

fn place<'a>(placed: Option<&'a Placed>, layout: Layout<'_>) -> Option<Layout<'a>> {
    let (_, node) = placed?;
    Some(Layout::with_offset(
        layout.position() - Point::ORIGIN,
        node,
    ))
}

/// The part of the content that a box of this height does not show.
fn hidden(content: Rectangle, height: f32, inset: f32) -> Option<Rectangle> {
    let over = content.height - height;
    (over > 0.0).then(|| {
        let shown = (height - inset.min(over)).max(0.0);
        Rectangle { y: content.y + shown, height: content.height - shown, ..content }
    })
}

fn outside(cursor: mouse::Cursor, hidden: Option<Rectangle>) -> mouse::Cursor {
    match hidden {
        Some(hidden) if cursor.is_over(hidden) => mouse::Cursor::Unavailable,
        _ => cursor,
    }
}

impl<Message> Widget<Message, Theme, Renderer> for FollowHeight<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State { edge: Spring::new(0.0), natural: 0.0, width: None })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(
            self.content.as_widget().size().width,
            Length::Shrink,
        )
    }

    fn size_hint(&self) -> Size<Length> {
        Size::new(
            self.content
                .as_widget()
                .size_hint()
                .width,
            Length::Shrink,
        )
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let edge_only = mem::take(&mut self.edge_only);
        let node = match self.placed.take() {
            Some((before, node)) if edge_only && before == *limits => node,
            _ => self
                .content
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, limits),
        };
        let natural = node.size();
        self.placed = Some((*limits, node));

        let state = tree.state.downcast_mut::<State>();
        let width = Some(limits.max().width);
        if self.still || state.width != width {
            state.edge.jump(natural.height);
        }
        state.natural = natural.height;
        state.width = width;
        layout::Node::new(limits.resolve(
            Length::Shrink,
            Length::Shrink,
            Size::new(natural.width, state.height(self.scale_factor)),
        ))
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(content) = place(self.placed.as_ref(), layout) {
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
        let mut height = layout.bounds().height;
        let mut moved = false;
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<State>();
            let before = state.height(self.scale_factor);
            if state.follow(*now, self.scale_factor, self.stop_on_reversal) {
                shell.request_redraw();
            }
            let after = state.height(self.scale_factor);
            if after != before {
                height = after;
                moved = true;
            }
        }
        if let Some(content) = place(self.placed.as_ref(), layout) {
            let hidden = hidden(content.bounds(), height, self.inset);
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                content,
                outside(cursor, hidden),
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
        let resized = shell.is_layout_invalid();
        if resized {
            // The content's new height is known only after the layout, so the next frame follows it.
            shell.request_redraw();
        }
        if moved {
            self.edge_only = !resized;
            shell.invalidate_layout();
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
        let Some(content) = place(self.placed.as_ref(), layout) else {
            return mouse::Interaction::default();
        };
        let hidden = hidden(
            content.bounds(),
            layout.bounds().height,
            self.inset,
        );
        self.content
            .as_widget()
            .mouse_interaction(
                &tree.children[0],
                content,
                outside(cursor, hidden),
                viewport,
                renderer,
            )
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
        let Some(content) = place(self.placed.as_ref(), layout) else {
            return;
        };
        let hidden = hidden(
            content.bounds(),
            layout.bounds().height,
            self.inset,
        );
        let cursor = outside(cursor, hidden);
        let draw = |renderer: &mut Renderer, viewport: &Rectangle| {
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
        let Some(hidden) = hidden else {
            draw(renderer, viewport);
            return;
        };
        let shown = Rectangle { height: hidden.y - viewport.y, ..*viewport };
        if let Some(shown) = shown.intersection(viewport) {
            // A viewport alone cuts texts and images but no quads.
            renderer.with_layer(shown, |renderer| draw(renderer, &shown));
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
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            place(self.placed.as_ref(), layout)?,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<FollowHeight<'a, Message>> for Element<'a, Message> {
    fn from(follow: FollowHeight<'a, Message>) -> Self {
        Element::new(follow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cut_runs_out_to_the_edge_at_the_end() {
        let content = Rectangle::new(Point::new(10.0, 100.0), Size::new(50.0, 400.0));
        let cut = |height| hidden(content, height, 8.0).map(|hidden| hidden.y - content.y);
        assert_eq!(cut(60.0), Some(52.0));
        assert_eq!(cut(392.0), Some(384.0));
        assert_eq!(cut(396.0), Some(392.0));
        assert_eq!(cut(399.0), Some(398.0));
        assert_eq!(cut(400.0), None);
        assert_eq!(cut(430.0), None, "a box that still shrinks");
        assert_eq!(cut(3.0), Some(0.0));
        assert_eq!(
            hidden(content, 60.0, 0.0),
            Some(Rectangle { y: 160.0, height: 340.0, ..content })
        );
    }
}
