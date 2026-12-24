//! Shakes a field sideways after a wrong PIN, by whole physical pixels.

use std::f32::consts::TAU;
use std::mem;
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay, renderer};
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse, window,
};

use crate::anim::{Easing, clock, motion, progress};
use crate::fade_through;

/// The one motion longer than the tokens allow. It holds nothing back while it plays.
pub const SHAKE: Duration = Duration::from_millis(400);
const SWINGS: f32 = 3.0;
const REACH: f32 = 8.0;
const LAST_REACH: f32 = 4.0;

type Placed = (layout::Limits, layout::Node);

/// When an owner's field starts to shake. The owner keeps the time and not the widget, because
/// the field often mounts after its failure, and a surface without frames must not play it late.
#[derive(Debug, Default)]
pub struct Failure {
    covered: bool,
    uncovered: Option<Instant>,
    at: Option<Instant>,
}

impl Failure {
    /// Whether another step stands in the field's place. Call it before [`Failure::strike`], so
    /// the shake waits for the fade that brings the field back.
    pub fn cover(&mut self, covered: bool) {
        if self.covered && !covered {
            self.uncovered = Some(clock::now() + motion::length(fade_through::OUT));
        }
        self.covered = covered;
    }

    /// Call it once per wrong PIN.
    pub fn strike(&mut self) {
        let now = clock::now();
        self.at = Some(
            self.uncovered
                .map_or(now, |uncovered| uncovered.max(now)),
        );
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn at(&self) -> Option<Instant> {
        self.at
    }
}

/// Moves the content's layout, so the caret, the input method and hit tests follow it. The box
/// itself keeps the content's place.
pub struct Shake<'a, Message> {
    content: Element<'a, Message>,
    since: Option<Instant>,
    scale_factor: f32,
    // Not a child of the box's node, so a step can keep it.
    placed: Option<Placed>,
    step_only: bool,
}

/// Another `since` starts one shake, from wherever the last one is.
pub fn shake<'a, Message>(
    content: impl Into<Element<'a, Message>>,
    since: Option<Instant>,
) -> Shake<'a, Message> {
    Shake { content: content.into(), since, scale_factor: 1.0, placed: None, step_only: false }
}

impl<Message> Shake<'_, Message> {
    /// The surface's, above 0.
    pub fn scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = scale_factor;
        self
    }

    fn shift(&self, state: &State) -> Vector {
        // A whole pixel can be up to 8 px wide here (see `common_scale`), so rounding up goes too far.
        let most = (self.scale_factor * REACH)
            .floor()
            .max(1.0);
        let pixels = (self.scale_factor * state.offset)
            .round()
            .clamp(-most, most);
        Vector::new(pixels / self.scale_factor, 0.0)
    }
}

fn wave(t: f32) -> f32 {
    if t >= 1.0 {
        return 0.0;
    }
    let swing = SWINGS * t;
    let reach = if swing < SWINGS - 1.0 { REACH } else { LAST_REACH };
    -reach * (TAU * swing).sin()
}

#[derive(Debug, Clone, Copy)]
struct Run {
    start: Instant,
    length: Duration,
    /// Where an interrupted shake left the field, and when.
    carry: f32,
    left: Instant,
}

impl Run {
    fn offset(&self, now: Instant) -> Option<f32> {
        let swung = progress(now, self.start, self.length);
        let returned = progress(now, self.left, motion::length(motion::QUICK));
        if swung >= 1.0 && (self.carry == 0.0 || returned >= 1.0) {
            return None;
        }
        let carry = self.carry * (1.0 - Easing::OutCubic.apply(returned));
        Some((wave(swung) + carry).clamp(-REACH, REACH))
    }
}

#[derive(Debug, Default)]
struct State {
    since: Option<Instant>,
    run: Option<Run>,
    offset: f32,
}

impl State {
    fn follow(&mut self, since: Option<Instant>, now: Instant) {
        if since == self.since {
            return;
        }
        self.since = since;
        self.advance(now);
        self.run = since.map(|start| Run {
            start,
            length: motion::length(SHAKE),
            carry: self.offset,
            left: now,
        });
        self.advance(now);
    }

    fn advance(&mut self, now: Instant) {
        if motion::off() {
            self.run = None;
        }
        let offset = self.run.and_then(|run| run.offset(now));
        if offset.is_none() {
            self.run = None;
        }
        self.offset = offset.unwrap_or(0.0);
    }

    fn next_frame(&self, now: Instant) -> Option<window::RedrawRequest> {
        let run = self.run?;
        Some(if now < run.start && self.offset == 0.0 {
            window::RedrawRequest::At(run.start)
        } else {
            window::RedrawRequest::NextFrame
        })
    }
}

fn place<'a>(placed: Option<&'a Placed>, layout: Layout<'_>, shift: Vector) -> Option<Layout<'a>> {
    let (_, node) = placed?;
    Some(Layout::with_offset(
        layout.position() - Point::ORIGIN + shift,
        node,
    ))
}

impl<Message> Widget<Message, Theme, Renderer> for Shake<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        let mut state = State::default();
        state.follow(self.since, clock::now());
        tree::State::new(state)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.state
            .downcast_mut::<State>()
            .follow(self.since, clock::now());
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
        let shift = self.shift(tree.state.downcast_ref());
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
        let before = self.shift(state);
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            state.advance(*now);
            if let Some(request) = state.next_frame(*now) {
                shell.request_redraw_at(request);
            }
        }
        let shift = self.shift(state);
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
        let shift = self.shift(tree.state.downcast_ref());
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
        let shift = self.shift(tree.state.downcast_ref());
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
        let shift = self.shift(tree.state.downcast_ref());
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            place(self.placed.as_ref(), layout, shift)?,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<Shake<'a, Message>> for Element<'a, Message> {
    fn from(shake: Shake<'a, Message>) -> Self {
        Element::new(shake)
    }
}

/// An output's scale from its size in both units, in the 120ths Wayland counts it in. A rotated
/// output swaps the sides of one of them, so the areas are compared.
pub fn output_scale(logical: (i32, i32), pixels: (i32, i32)) -> Option<f32> {
    let area = |(width, height): (i32, i32)| f64::from(width.max(0)) * f64::from(height.max(0));
    let parts = ((area(pixels) / area(logical)).sqrt() * 120.0).round();
    (parts.is_finite() && parts >= 1.0).then(|| (parts / 120.0) as f32)
}

/// One scale factor whose whole pixels are whole on every output, for a view that is drawn on all
/// of them and can't tell which one it is on.
pub fn common_scale(scales: &[f32]) -> f32 {
    let Some((&first, rest)) = scales.split_first() else {
        return 1.0;
    };
    if rest.iter().all(|scale| *scale == first) {
        return first;
    }
    let whole = |scale: f32, step: u8| {
        let pixels = scale * f32::from(step);
        (pixels - pixels.round()).abs() < 0.01
    };
    (1..=REACH as u8)
        .find(|&step| {
            scales
                .iter()
                .all(|&scale| whole(scale, step))
        })
        .map_or(1.0, |step| 1.0 / f32::from(step))
}
