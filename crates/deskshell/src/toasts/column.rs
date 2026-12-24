//! The toast column: places each card for the frame's instant and reports the height at rest.

use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::operation::Outcome;
use iced::advanced::widget::{self, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, renderer};
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Task, Theme, mouse, touch, window,
};

use super::place::Place;
use super::{Message, SPACING, WIDTH};

/// Clear pixels below the last card. When the surface grows, Hyprland stretches the last row of the
/// old buffer over the new area until the next buffer, and a card's border would show as a band.
const EDGE: f32 = 1.0;

pub struct Column<'a> {
    children: Vec<Child<'a>>,
}

struct Child<'a> {
    key: u64,
    place: Place,
    content: Element<'a, Message>,
}

#[derive(Debug)]
struct State {
    keys: Vec<u64>,
    /// The last frame's instant. A rebuild lays out for it, and the next frame moves on.
    at: Instant,
    still: bool,
    rest: f32,
    wanted: f32,
    space: f32,
    reported: Option<f32>,
    /// The cursor is where this one is, or where the finger was lifted.
    pointer: Pointer,
    /// The cards that are pressed, until the release.
    held: Vec<(Pointer, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pointer {
    Mouse,
    Finger(touch::Finger),
}

impl State {
    fn held(&self) -> Option<u64> {
        self.held
            .iter()
            .find(|(by, _)| *by == self.pointer)
            .map(|(_, key)| *key)
    }

    /// Whether the pointer held a card.
    fn release(&mut self) -> bool {
        let before = self.held.len();
        self.held
            .retain(|(by, _)| *by != self.pointer);
        self.held.len() < before
    }
}

impl<'a> Column<'a> {
    pub fn with_capacity(capacity: usize) -> Self {
        Self { children: Vec::with_capacity(capacity) }
    }

    pub fn push(
        mut self,
        key: u64,
        place: Place,
        content: impl Into<Element<'a, Message>>,
    ) -> Self {
        self.children
            .push(Child { key, place, content: content.into() });
        self
    }

    fn places(&self) -> impl Iterator<Item = Place> + '_ {
        self.children
            .iter()
            .map(|child| child.place)
    }

    fn moves(&self, at: Instant) -> bool {
        self.places()
            .enumerate()
            .any(|(index, place)| place.moves(self.places().skip(index + 1), at))
    }

    /// The one card that gets the pointer. A lifted finger is nowhere.
    fn target(
        &self,
        state: &State,
        trees: &[Tree],
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> Option<u64> {
        match (state.held(), state.pointer) {
            (None, Pointer::Mouse) => self.top(state, trees, layout, cursor, viewport, renderer),
            (held, _) => held,
        }
    }

    /// Cards overlap while they make room, and the last one drawn is on top.
    fn top(
        &self,
        state: &State,
        trees: &[Tree],
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> Option<u64> {
        self.children
            .iter()
            .zip(trees)
            .zip(layout.children())
            .rev()
            .filter(|((child, _), _)| !child.place.leaves() && !child.place.waits(state.at))
            .find(|((child, tree), layout)| {
                child
                    .content
                    .as_widget()
                    .mouse_interaction(tree, *layout, cursor, viewport, renderer)
                    != mouse::Interaction::None
            })
            .map(|((child, _), _)| child.key)
    }
}

impl Child<'_> {
    fn cursor(&self, target: Option<u64>, cursor: mouse::Cursor) -> mouse::Cursor {
        if self.place.leaves() {
            mouse::Cursor::Unavailable
        } else if target == Some(self.key) {
            cursor
        } else {
            cursor.levitate()
        }
    }
}

fn pointer(event: &Event) -> Option<Pointer> {
    match event {
        Event::Mouse(_) => Some(Pointer::Mouse),
        Event::Touch(
            touch::Event::FingerPressed { id, .. }
            | touch::Event::FingerMoved { id, .. }
            | touch::Event::FingerLifted { id, .. }
            | touch::Event::FingerLost { id, .. },
        ) => Some(Pointer::Finger(*id)),
        _ => None,
    }
}

fn presses(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. })
    )
}

// A held button keeps the pointer on its surface, so after a leave the release will not come.
fn releases(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left) | mouse::Event::CursorLeft)
            | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. })
    )
}

/// What a card does not take of its `full` height. In between it is whole pixels, so the texts and
/// edges of the cards below stay rigid. Both ends are exact.
fn missing(room: f32, full: f32) -> f32 {
    if room == 0.0 { full } else { ((1.0 - room) * full).round() }
}

impl Widget<Message, Theme, Renderer> for Column<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            keys: self
                .children
                .iter()
                .map(|child| child.key)
                .collect(),
            at: Instant::now(),
            still: true,
            rest: 0.0,
            wanted: 0.0,
            space: 0.0,
            reported: None,
            pointer: Pointer::Mouse,
            held: Vec::new(),
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.children
            .iter()
            .map(|child| Tree::new(&child.content))
            .collect()
    }

    // iced's keyed column pairs by position when the count stays the same, so a press would pass
    // to a neighbour.
    fn diff(&self, tree: &mut Tree) {
        let Tree { state, children: trees, .. } = tree;
        let keys = &mut state.downcast_mut::<State>().keys;
        for (at, child) in self.children.iter().enumerate() {
            match keys[at..]
                .iter()
                .position(|key| *key == child.key)
            {
                Some(ahead) => {
                    keys[at..=at + ahead].rotate_right(1);
                    trees[at..=at + ahead].rotate_right(1);
                    trees[at].diff(&child.content);
                }
                None => {
                    keys.insert(at, child.key);
                    trees.insert(at, Tree::new(&child.content));
                }
            }
        }
        keys.truncate(self.children.len());
        trees.truncate(self.children.len());
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(WIDTH), Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let Tree { state, children: trees, .. } = tree;
        let state = state.downcast_mut::<State>();
        // Compressed, so fill heights inside take their content's height, not infinity.
        let natural = layout::Limits::with_compression(
            Size::ZERO,
            Size::new(WIDTH, f32::INFINITY),
            Size::new(false, true),
        );
        let mut nodes: Vec<layout::Node> = Vec::with_capacity(self.children.len());
        let mut top = 0.0;
        for (index, tree) in trees.iter_mut().enumerate() {
            let child = &mut self.children[index];
            let mut node = child
                .content
                .as_widget_mut()
                .layout(tree, renderer, &natural);
            let place = child.place;
            let missing: f32 = self
                .places()
                .zip(&nodes)
                .map(|(above, node)| {
                    missing(
                        above.room(place, state.at),
                        node.size().height + SPACING,
                    )
                })
                .sum();
            node.move_to_mut(Point::new(
                place.x(state.at).round(),
                top - missing,
            ));
            top += node.size().height + SPACING;
            nodes.push(node);
        }
        state.still = !self.moves(state.at);
        state.rest = (top - SPACING).max(0.0);
        state.space = limits.max().height;
        let height = state.rest + EDGE;
        // Shrinks once, after the last exit.
        state.wanted =
            if self.places().any(Place::leaves) { height.max(state.wanted) } else { height };
        layout::Node::with_children(Size::new(WIDTH, state.rest), nodes)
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
        let Tree { state, children: trees, .. } = tree;
        let state = state.downcast_mut::<State>();
        if let Some(pointer) = pointer(event) {
            state.pointer = pointer;
        }
        let target = if presses(event) {
            state.release();
            let top = self.top(state, trees, layout, cursor, viewport, renderer);
            state
                .held
                .extend(top.map(|key| (state.pointer, key)));
            top
        } else {
            self.target(state, trees, layout, cursor, viewport, renderer)
        };
        let released = releases(event);
        if released && state.release() {
            // The pointer may be on another card now, which looks for it at a move or a frame.
            shell.request_redraw();
        }
        // A button takes any finger's release for its own.
        let lifted = released && matches!(event, Event::Touch(_));
        for ((child, tree), layout) in self
            .children
            .iter_mut()
            .zip(trees)
            .zip(layout.children())
        {
            // iced's button looks disabled until a frame reaches it, so frames go through.
            if child.place.leaves() && !matches!(event, Event::Window(_)) {
                continue;
            }
            if lifted && target != Some(child.key) {
                continue;
            }
            let cursor = child.cursor(target, cursor);
            child.content.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }

        let Event::Window(window::Event::RedrawRequested(now)) = event else {
            return;
        };
        state.at = *now;
        let moves = self.moves(*now);
        if moves || !state.still {
            shell.invalidate_layout();
        }
        if moves {
            shell.request_redraw();
        }
        if state.reported != Some(state.wanted) {
            state.reported = Some(state.wanted);
            shell.publish(Message::Height(state.wanted));
        }
        // A fractional scale can round the surface down by less than a pixel.
        if state.rest < state.space + 1.0
            && self
                .places()
                .any(|place| place.waits(*now))
        {
            shell.publish(Message::Room);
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
        let state = tree.state.downcast_ref::<State>();
        let target = self.target(
            state,
            &tree.children,
            layout,
            cursor,
            viewport,
            renderer,
        );
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .find(|((child, _), _)| target == Some(child.key) && !child.place.leaves())
            .map(|((child, tree), layout)| {
                child
                    .content
                    .as_widget()
                    .mouse_interaction(tree, layout, cursor, viewport, renderer)
            })
            .unwrap_or_default()
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.custom(
            None,
            layout.bounds(),
            tree.state.downcast_mut::<State>(),
        );
        operation.traverse(&mut |operation| {
            for ((child, tree), layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
                .filter(|((child, _), _)| !child.place.leaves())
            {
                child
                    .content
                    .as_widget_mut()
                    .operate(tree, layout, renderer, operation);
            }
        });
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
        let state = tree.state.downcast_ref::<State>();
        let target = self.target(
            state,
            &tree.children,
            layout,
            cursor,
            viewport,
            renderer,
        );
        for ((child, tree), layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .filter(|((child, _), _)| !child.place.is_out(state.at))
        {
            let cursor = child.cursor(target, cursor);
            child.content.as_widget().draw(
                tree, renderer, theme, style, layout, cursor, viewport,
            );
        }
    }
}

impl<'a> From<Column<'a>> for Element<'a, Message> {
    fn from(column: Column<'a>) -> Self {
        Element::new(column)
    }
}

/// Reads the height from the layout, so the surface grows before the first frame that needs it,
/// and also while it is covered and gets no frames.
pub fn read_height() -> Task<Message> {
    widget::operate(Wanted(None)).map(Message::Height)
}

struct Wanted(Option<f32>);

impl Operation<f32> for Wanted {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<f32>)) {
        operate(self);
    }

    fn custom(
        &mut self,
        _id: Option<&widget::Id>,
        _bounds: Rectangle,
        state: &mut dyn std::any::Any,
    ) {
        if let Some(state) = state.downcast_ref::<State>() {
            self.0 = Some(state.wanted);
        }
    }

    fn finish(&self) -> Outcome<f32> {
        self.0
            .map_or(Outcome::None, Outcome::Some)
    }
}

#[cfg(test)]
mod tests;
