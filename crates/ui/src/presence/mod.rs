//! A keyed row or column that reveals its children by size.

mod axis;
mod uncover;

pub use uncover::{Uncover, uncover_x, uncover_y};

use std::any::Any;
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, overlay, renderer};
use iced::{
    Alignment, Element, Event, Length, Padding, Pixels, Rectangle, Renderer, Size, Theme, Vector,
    mouse, window,
};

use crate::anim::{Easing, Lerp as _, Tween, clock, motion};
use axis::{Axis, inside};

/// How long an owner keeps an item that leaves, to pass through `motion::length`. An exit ends
/// on the first frame that comes `EXIT` after the removal.
pub const HOLD: Duration = motion::EXIT.saturating_add(Duration::from_millis(50));

type OnExtent<'a, Message> = Box<dyn Fn(f32) -> Message + 'a>;

/// A child's plate fills the animated length it is given, and what must keep its natural size sits
/// in `uncover_x` or `uncover_y`. Keep this widget mounted when it is empty. A change of the motion
/// settings ends every reveal that runs, as it ends the exits an owner holds.
pub struct Presence<'a, K, Message> {
    axis: Axis,
    spacing: f32,
    padding: Padding,
    cross: Length,
    align: Alignment,
    still: bool,
    on_extent: Option<OnExtent<'a, Message>>,
    children: Vec<Child<'a, K, Message>>,
}

struct Child<'a, K, Message> {
    key: K,
    leaving: bool,
    content: Element<'a, Message>,
}

pub fn presence_row<'a, K, Message>() -> Presence<'a, K, Message> {
    Presence::new(Axis::X)
}

pub fn presence_column<'a, K, Message>() -> Presence<'a, K, Message> {
    Presence::new(Axis::Y)
}

impl<'a, K, Message> Presence<'a, K, Message> {
    fn new(axis: Axis) -> Self {
        Self {
            axis,
            spacing: 0.0,
            padding: Padding::ZERO,
            cross: Length::Shrink,
            align: Alignment::Start,
            still: false,
            on_extent: None,
            children: Vec::new(),
        }
    }

    pub fn push(mut self, key: K, leaving: bool, content: impl Into<Element<'a, Message>>) -> Self {
        let content = content.into();
        let size = content.as_widget().size_hint();
        self.cross = self
            .cross
            .enclose(self.axis.cross(size));
        self.children
            .push(Child { key, leaving, content });
        self
    }

    pub fn extend(
        mut self,
        children: impl IntoIterator<Item = (K, bool, Element<'a, Message>)>,
    ) -> Self {
        let children = children.into_iter();
        self.children
            .reserve(children.size_hint().0);
        children.fold(self, |presence, (key, leaving, content)| {
            presence.push(key, leaving, content)
        })
    }

    pub fn spacing(mut self, spacing: impl Into<Pixels>) -> Self {
        self.spacing = spacing.into().0;
        self
    }

    /// Along the axis the padding comes and goes with the first and last child.
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }

    /// The height of a row or the width of a column.
    pub fn cross(mut self, length: impl Into<Length>) -> Self {
        self.cross = length.into();
        self
    }

    pub fn align(mut self, align: impl Into<Alignment>) -> Self {
        self.align = align.into();
        self
    }

    /// Everything is at its target at once, for a surface that is covered or not ready.
    pub fn still(mut self, still: bool) -> Self {
        self.still = still;
        self
    }

    /// Publishes the length at rest: on the first frame, when it grows, and once the motion has
    /// rested when it shrinks.
    /// A surface without frames reports when its frames return, so an owner must not need the
    /// length before that.
    pub fn on_extent(mut self, on_extent: impl Fn(f32) -> Message + 'a) -> Self {
        self.on_extent = Some(Box::new(on_extent));
        self
    }
}

#[derive(Debug)]
struct State<K> {
    slots: Vec<Slot<K>>,
    motion: motion::State,
    drawn: bool,
    max_cross: f32,
    most: f32,
    rest: f32,
    reported: Option<f32>,
}

#[derive(Debug)]
struct Slot<K> {
    key: K,
    leaving: bool,
    reveal: Reveal,
    natural: Option<Size>,
    // As laid out, the gap in front and the length.
    gap: f32,
    extent: f32,
}

impl<K: Clone> Slot<K> {
    fn new<Message>(child: &Child<'_, K, Message>, shown: bool) -> Self {
        Self {
            key: child.key.clone(),
            leaving: child.leaving,
            reveal: Reveal::at(shown),
            natural: None,
            gap: 0.0,
            extent: 0.0,
        }
    }
}

impl<K> Slot<K> {
    fn visible(&self, axis: Axis, bounds: Rectangle, viewport: &Rectangle) -> Rectangle {
        axis.slab(bounds, self.extent, viewport)
    }

    fn cursor(
        &self,
        axis: Axis,
        bounds: Rectangle,
        viewport: &Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Cursor {
        if self.leaving {
            mouse::Cursor::Unavailable
        } else if self.reveal.value() < 1.0 {
            inside(cursor, self.visible(axis, bounds, viewport))
        } else {
            cursor
        }
    }
}

/// The shown part of a child, 0 to 1. The tween runs from 0 to 1 over each change.
#[derive(Debug)]
struct Reveal {
    shown: bool,
    from: f32,
    run: Tween<f32>,
}

impl Reveal {
    fn at(shown: bool) -> Self {
        Self { shown, from: 0.0, run: Tween::new(1.0, Duration::ZERO, Easing::Linear) }
    }

    fn end(&self) -> f32 {
        if self.shown { 1.0 } else { 0.0 }
    }

    fn value(&self) -> f32 {
        if !self.run.moving() {
            return self.end();
        }
        self.from
            .lerp(self.end(), self.run.value())
    }

    fn aim(&mut self, shown: bool, now: Instant) {
        if shown == self.shown {
            return;
        }
        // The value of the last frame, not of `now`, so it turns back from what is on screen.
        self.from = self.value();
        self.shown = shown;
        let (duration, easing) =
            if shown { (motion::ENTER, Easing::OutCubic) } else { (motion::EXIT, Easing::In) };
        self.run = Tween::new(0.0, duration, easing);
        if self.from == self.end() {
            self.run.jump(1.0);
        } else {
            self.run.set(1.0, now);
        }
    }

    fn settle(&mut self, now: Instant) -> bool {
        self.run.settle(now)
    }
}

/// Finds a presence that still moves. Between two of its pixels it leaves the layout valid, so
/// an owner that waits for rest has to ask with this.
#[derive(Debug, Default)]
pub struct Moving(bool);

impl Moving {
    pub fn found(&self) -> bool {
        self.0
    }
}

impl Operation for Moving {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        self.0 |= state
            .downcast_ref::<Self>()
            .is_some_and(|inner| inner.0);
    }
}

/// The hidden rest is whole pixels, so the texts next to it keep their subpixel phase.
fn part(whole: f32, shown: f32) -> f32 {
    if shown <= 0.0 {
        return 0.0;
    }
    (whole - (whole * (1.0 - shown)).round()).max(0.0)
}

impl<K, Message> Widget<Message, Theme, Renderer> for Presence<'_, K, Message>
where
    K: Clone + PartialEq + 'static,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State<K>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            slots: self
                .children
                .iter()
                .map(|child| Slot::new(child, !child.leaving))
                .collect(),
            motion: motion::current(),
            drawn: false,
            max_cross: 0.0,
            most: 0.0,
            rest: 0.0,
            reported: None,
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.children
            .iter()
            .map(|child| Tree::new(&child.content))
            .collect()
    }

    // Trees and slots move together by key before any child is diffed. iced's keyed column pairs
    // by position when the count stays the same.
    fn diff(&self, tree: &mut Tree) {
        let Tree { state, children: trees, .. } = tree;
        let State { slots, motion, drawn, .. } = state.downcast_mut::<State<K>>();
        let jump = self.still || !*drawn;
        let before = std::mem::replace(motion, motion::current());
        if before != *motion {
            for slot in slots.iter_mut() {
                slot.reveal.run.jump(1.0);
            }
        }
        let now = clock::now();
        for (at, child) in self.children.iter().enumerate() {
            match slots[at..]
                .iter()
                .position(|slot| slot.key == child.key)
            {
                Some(ahead) => {
                    slots[at..=at + ahead].rotate_right(1);
                    trees[at..=at + ahead].rotate_right(1);
                    trees[at].diff(&child.content);
                }
                None => {
                    slots.insert(at, Slot::new(child, false));
                    trees.insert(at, Tree::new(&child.content));
                }
            }
            let slot = &mut slots[at];
            slot.leaving = child.leaving;
            slot.natural = None;
            if jump {
                slot.reveal = Reveal::at(!child.leaving);
            } else {
                slot.reveal.aim(!child.leaving, now);
            }
        }
        slots.truncate(self.children.len());
        trees.truncate(self.children.len());
    }

    fn size(&self) -> Size<Length> {
        self.axis
            .size(Length::Shrink, self.cross)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let axis = self.axis;
        let size = self.size();
        let limits = limits
            .width(size.width)
            .height(size.height);
        if self.children.is_empty() {
            let state = tree.state.downcast_mut::<State<K>>();
            state.most = 0.0;
            state.rest = 0.0;
            return layout::Node::new(limits.resolve(size.width, size.height, Size::ZERO));
        }

        let Tree { state, children: trees, .. } = tree;
        let state = state.downcast_mut::<State<K>>();
        let [lead, trail, over, under] = axis.padding(self.padding);
        let inner = limits.shrink(self.padding);
        let max_cross = axis.cross(inner.max());
        let remeasure = state.max_cross != max_cross;
        state.max_cross = max_cross;
        let compress = axis.cross(inner.compression());
        let natural = axis.natural(&inner.loose());

        let most = state
            .slots
            .iter()
            .fold(0.0, |most: f32, slot| {
                most.max(slot.reveal.value())
            });
        state.most = most;
        let mut along = part(lead, most);
        let mut cross = if compress { 0.0 } else { max_cross };
        let mut rest = 0.0;
        let mut any_stays = false;
        let mut before: f32 = 0.0;
        let mut nodes = Vec::with_capacity(self.children.len());
        for ((child, tree), slot) in self
            .children
            .iter_mut()
            .zip(trees)
            .zip(&mut state.slots)
        {
            let content = child.content.as_widget_mut();
            let shown = slot.reveal.value();
            let mut node = if shown == 1.0 {
                let node = content.layout(tree, renderer, &natural);
                slot.natural = Some(node.size());
                slot.extent = axis.main(node.size());
                node
            } else {
                let size = match slot.natural {
                    Some(size) if !remeasure => size,
                    _ => content
                        .layout(tree, renderer, &natural)
                        .size(),
                };
                slot.natural = Some(size);
                slot.extent = part(axis.main(size), shown);
                let given = layout::Limits::with_compression(
                    axis.size(slot.extent, 0.0),
                    axis.size(slot.extent, axis.cross(size)),
                    axis.size(false, compress),
                );
                content.layout(tree, renderer, &given)
            };
            // A gap needs a child on both sides. With this it is gone when either one is.
            slot.gap = part(self.spacing, shown.min(before));
            along += slot.gap;
            before = before.max(shown);
            node.move_to_mut(axis.point(along, over));
            along += slot.extent;
            cross = cross.max(axis.cross(node.size()));
            nodes.push(node);
            if !slot.leaving {
                rest += slot
                    .natural
                    .map_or(0.0, |size| axis.main(size));
                if any_stays {
                    rest += self.spacing;
                }
                any_stays = true;
            }
        }
        if any_stays {
            rest += lead + trail;
        }
        along += part(trail, most);

        for node in &mut nodes {
            let spare = cross - axis.cross(node.size());
            let shift = match self.align {
                Alignment::Start => 0.0,
                Alignment::Center => spare / 2.0,
                Alignment::End => spare,
            };
            let shift = axis.point(0.0, shift);
            node.translate_mut(Vector::new(shift.x, shift.y));
        }

        let resolve = |main| {
            limits.resolve(
                size.width,
                size.height,
                axis.size(main, cross + over + under),
            )
        };
        state.rest = axis.main(resolve(rest));
        layout::Node::with_children(resolve(along), nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        let moving = tree
            .state
            .downcast_ref::<State<K>>()
            .slots
            .iter()
            .any(|slot| slot.reveal.run.moving());
        operation.custom(None, layout.bounds(), &mut Moving(moving));
        operation.traverse(&mut |operation| {
            for ((child, tree), layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
                .filter(|((child, _), _)| !child.leaving)
            {
                child
                    .content
                    .as_widget_mut()
                    .operate(tree, layout, renderer, operation);
            }
        });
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
        let state = tree.state.downcast_mut::<State<K>>();

        // The children get their own shell, so that only their own layout changes are seen here.
        let mut messages = Vec::new();
        let mut inner = Shell::new(&mut messages);
        if shell.is_event_captured() {
            inner.capture_event();
        }
        for (((child, tree), slot), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(&state.slots)
            .zip(layout.children())
        {
            // iced's button looks disabled until a frame reaches it, so frames go through.
            if slot.leaving && !matches!(event, Event::Window(_)) {
                continue;
            }
            let cursor = slot.cursor(self.axis, layout.bounds(), viewport, cursor);
            child.content.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, &mut inner, viewport,
            );
        }
        let resized = inner.is_layout_invalid();
        shell.merge(inner, |message| message);
        if resized {
            for slot in &mut state.slots {
                slot.natural = None;
            }
        }

        let Event::Window(window::Event::RedrawRequested(now)) = event else {
            return;
        };
        state.drawn = true;
        let mut moving = false;
        let mut changed = false;
        let mut before: f32 = 0.0;
        for slot in &mut state.slots {
            let last = slot.reveal.value();
            moving |= slot.reveal.settle(*now);
            let shown = slot.reveal.value();
            // A child at rest is laid out without a given length, so it can differ inside.
            changed |= (shown == 1.0 && last < 1.0)
                || part(self.spacing, shown.min(before)) != slot.gap
                || slot
                    .natural
                    .is_some_and(|size| part(self.axis.main(size), shown) != slot.extent);
            before = before.max(shown);
        }
        let [lead, trail, ..] = self.axis.padding(self.padding);
        changed |= [lead, trail]
            .into_iter()
            .any(|side| part(side, before) != part(side, state.most));
        if changed {
            shell.invalidate_layout();
        }
        // The children saw this frame at their old places, so the last step needs a frame after it
        // for what is hovered there now.
        if moving || changed {
            shell.request_redraw();
        }

        let Some(on_extent) = &self.on_extent else {
            return;
        };
        if resized {
            // A child changes its own size now, so the length at rest is known a frame later.
            shell.request_redraw();
        } else if state
            .reported
            .is_none_or(|reported| state.rest > reported || (state.rest < reported && !moving))
        {
            let rest = state.rest;
            let mut inside = Moving::default();
            for ((child, tree), layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
                .filter(|((child, _), _)| !child.leaving)
            {
                child
                    .content
                    .as_widget_mut()
                    .operate(tree, layout, renderer, &mut inside);
            }
            if !inside.found() {
                tree.state
                    .downcast_mut::<State<K>>()
                    .reported = Some(rest);
                shell.publish(on_extent(rest));
            }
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
        let slots = &tree
            .state
            .downcast_ref::<State<K>>()
            .slots;
        self.children
            .iter()
            .zip(&tree.children)
            .zip(slots)
            .zip(layout.children())
            .map(|(((child, tree), slot), layout)| {
                let cursor = slot.cursor(self.axis, layout.bounds(), viewport, cursor);
                child
                    .content
                    .as_widget()
                    .mouse_interaction(tree, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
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
        let slots = &tree
            .state
            .downcast_ref::<State<K>>()
            .slots;
        for (((child, tree), slot), layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(slots)
            .zip(layout.children())
            .filter(|((_, slot), layout)| slot.extent > 0.0 && layout.bounds().intersects(viewport))
        {
            let bounds = layout.bounds();
            let content = child.content.as_widget();
            let cursor = slot.cursor(self.axis, bounds, viewport, cursor);
            // Only a child that does not keep to the length it was given.
            if self.axis.main(bounds.size()) > slot.extent {
                let visible = slot.visible(self.axis, bounds, viewport);
                if let Some(clip) = visible.intersection(viewport) {
                    renderer.with_layer(clip, |renderer| {
                        content.draw(
                            tree, renderer, theme, style, layout, cursor, &clip,
                        );
                    });
                }
            } else {
                content.draw(
                    tree, renderer, theme, style, layout, cursor, viewport,
                );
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
        let overlays: Vec<_> = self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
            .filter(|((child, _), _)| !child.leaving)
            .filter_map(|((child, tree), layout)| {
                child
                    .content
                    .as_widget_mut()
                    .overlay(tree, layout, renderer, viewport, translation)
            })
            .collect();
        (!overlays.is_empty()).then(|| overlay::Group::with_children(overlays).overlay())
    }
}

impl<'a, K, Message> From<Presence<'a, K, Message>> for Element<'a, Message>
where
    K: Clone + PartialEq + 'static,
    Message: 'a,
{
    fn from(presence: Presence<'a, K, Message>) -> Self {
        Element::new(presence)
    }
}
