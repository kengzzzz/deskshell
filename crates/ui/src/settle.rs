//! Eases a new card the last few pixels into its place, by whole physical pixels.

use std::mem;
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay, renderer};
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse, window,
};

use crate::anim::{Easing, motion, progress};

type Placed = (layout::Limits, layout::Node);

/// Moves the content's layout, so input, scrolling, the input method and overlays follow it.
/// The box itself keeps the content's place at rest.
pub struct Settle<'a, Message> {
    content: Element<'a, Message>,
    from: Vector,
    scale_factor: f32,
    delay: Duration,
    still: bool,
    // Not a child of the box's node, so a step can keep it.
    placed: Option<Placed>,
    step_only: bool,
}

/// `from` is where the content starts, seen from its place.
pub fn settle<'a, Message>(
    content: impl Into<Element<'a, Message>>,
    from: Vector,
) -> Settle<'a, Message> {
    Settle {
        content: content.into(),
        from,
        scale_factor: 1.0,
        delay: Duration::ZERO,
        still: false,
        placed: None,
        step_only: false,
    }
}

impl<Message> Settle<'_, Message> {
    /// The surface's, above 0.
    pub fn scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = scale_factor;
        self
    }

    /// Waits this long at the start, whatever the motion scale is.
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Never plays, not even once this is false again.
    pub fn still(mut self, still: bool) -> Self {
        self.still = still;
        self
    }

    fn shift(&self, left: f32) -> Vector {
        let snap =
            |distance: f32| (self.scale_factor * distance * left).round() / self.scale_factor;
        Vector::new(snap(self.from.x), snap(self.from.y))
    }

    /// The part of the way that is left once the drawn place changes next.
    fn next_step(&self, left: f32) -> f32 {
        let step = |distance: f32| {
            let pixels = (self.scale_factor * distance).abs();
            (((pixels * left).round() - 0.5) / pixels).max(0.0)
        };
        [self.from.x, self.from.y]
            .into_iter()
            .filter(|distance| *distance != 0.0)
            .map(step)
            .fold(0.0, f32::max)
    }
}

// A surface's first redraw comes before its swapchain and its map. The second waits for the
// frame callback the compositor sends at the map, so the clock starts there.
#[derive(Debug, Clone, Copy)]
enum Clock {
    Unseen,
    Drawn,
    Running { start: Instant, length: Duration },
    Rested,
}

#[derive(Debug)]
struct State {
    clock: Clock,
    left: f32,
}

impl State {
    fn rest(&mut self) {
        *self = Self { clock: Clock::Rested, left: 0.0 };
    }
}

impl<Message> Settle<'_, Message> {
    fn advance(&self, state: &mut State, now: Instant, shell: &mut Shell<'_, Message>) {
        if self.still || motion::off() {
            state.rest();
        }
        let (start, length) = match state.clock {
            Clock::Rested => return,
            Clock::Unseen => {
                state.clock = Clock::Drawn;
                shell.request_redraw();
                return;
            }
            Clock::Drawn => (now + self.delay, motion::length(motion::ENTER)),
            Clock::Running { start, length } => (start, length),
        };
        state.clock = Clock::Running { start, length };
        state.left = 1.0 - Easing::OutCubic.apply(progress(now, start, length));
        if self.shift(state.left) == Vector::ZERO {
            state.rest();
            return;
        }
        // Nothing changes between two steps, so no frame is drawn there. The curve is
        // `left = (1 - t)^3`, solved for the time.
        let t = 1.0 - self.next_step(state.left).cbrt();
        shell.request_redraw_at(start + length.mul_f32(t));
    }
}

fn place<'a>(placed: Option<&'a Placed>, layout: Layout<'_>, shift: Vector) -> Option<Layout<'a>> {
    let (_, node) = placed?;
    Some(Layout::with_offset(
        layout.position() - Point::ORIGIN + shift,
        node,
    ))
}

impl<Message> Widget<Message, Theme, Renderer> for Settle<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        let mut state = State { clock: Clock::Unseen, left: 1.0 };
        if self.still || motion::off() {
            state.rest();
        }
        tree::State::new(state)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let step_only = mem::take(&mut self.step_only);
        let node = match self.placed.take() {
            Some((before, node)) if step_only && before == *limits => node,
            _ => self
                .content
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, limits),
        };
        let size = node.size();
        self.placed = Some((*limits, node));
        layout::Node::new(size)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let shift = self.shift(tree.state.downcast_ref::<State>().left);
        if let Some(content) = place(self.placed.as_ref(), layout, shift) {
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
        let state = tree.state.downcast_mut::<State>();
        let before = self.shift(state.left);
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            self.advance(state, *now, shell);
        }
        let shift = self.shift(state.left);
        if let Some(content) = place(self.placed.as_ref(), layout, shift) {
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
        if shift != before {
            // An open overlay is placed again only with the layout.
            self.step_only = !shell.is_layout_invalid();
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
        let shift = self.shift(tree.state.downcast_ref::<State>().left);
        place(self.placed.as_ref(), layout, shift).map_or_else(
            mouse::Interaction::default,
            |content| {
                self.content
                    .as_widget()
                    .mouse_interaction(
                        &tree.children[0],
                        content,
                        cursor,
                        viewport,
                        renderer,
                    )
            },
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
        let shift = self.shift(tree.state.downcast_ref::<State>().left);
        if let Some(content) = place(self.placed.as_ref(), layout, shift) {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                content,
                cursor,
                viewport,
            );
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
        let shift = self.shift(tree.state.downcast_ref::<State>().left);
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            place(self.placed.as_ref(), layout, shift)?,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<Settle<'a, Message>> for Element<'a, Message> {
    fn from(settle: Settle<'a, Message>) -> Self {
        Element::new(settle)
    }
}
