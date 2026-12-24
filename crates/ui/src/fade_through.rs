//! Swaps one step's content for the next: the old one fades out, then the new one fades in.

use std::cell::Cell;
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, clipboard, overlay, renderer};
use iced::widget::text;
use iced::{
    Color, Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector, mouse, touch, window,
};

use crate::anim::{clock, motion, progress};
use crate::theme::dim;

pub const OUT: Duration = motion::QUICK;
pub const IN: Duration = motion::SHORT;

thread_local! {
    static ALPHA: Cell<f32> = const { Cell::new(1.0) };
}

/// How much of a piece shows in the frame being drawn. iced has no group opacity, so each piece
/// that can stand inside a fade draws with it.
pub fn alpha() -> f32 {
    ALPHA.get()
}

/// `color` at [`alpha`]. Call it while drawing, such as in a style closure.
pub fn ink(color: Color) -> Color {
    dim(color, alpha())
}

/// The style of a text whose colour fades with its step.
pub fn inked(color: Color) -> impl Fn(&Theme) -> text::Style + Copy {
    move |_| text::Style { color: Some(ink(color)) }
}

struct Faded {
    before: f32,
}

impl Faded {
    fn by(alpha: f32) -> Self {
        let before = ALPHA.get();
        ALPHA.set(before * alpha);
        Self { before }
    }
}

impl Drop for Faded {
    fn drop(&mut self) {
        ALPHA.set(self.before);
    }
}

/// The new step takes keys from its first frame, and the pointer once the old one is gone, so a
/// click never lands on something not drawn yet. A press before that acts on nothing, and the next
/// frame shows the new step whole. The old step is only a picture that gets no input.
pub struct FadeThrough<'a, K, Message> {
    step: K,
    subject: u64,
    still: bool,
    presses_from: Option<Instant>,
    build: Box<dyn FnMut(K) -> Element<'a, Message> + 'a>,
    content: Element<'a, Message>,
    leaving: Option<Element<'a, Message>>,
}

/// `build` makes the content of a step. It runs again for the step before while that one fades.
pub fn fade_through<'a, K: Copy, Message>(
    step: K,
    mut build: impl FnMut(K) -> Element<'a, Message> + 'a,
) -> FadeThrough<'a, K, Message> {
    let content = build(step);
    FadeThrough {
        step,
        subject: 0,
        still: false,
        presses_from: None,
        build: Box::new(build),
        content,
        leaving: None,
    }
}

impl<K, Message> FadeThrough<'_, K, Message> {
    /// What the content is about. Another subject shows at once, so nothing of the old one stays
    /// over a new request.
    pub fn subject(mut self, subject: u64) -> Self {
        self.subject = subject;
        self
    }

    /// Ends a fade at once, for content that must be seen now.
    pub fn still(mut self, still: bool) -> Self {
        self.still = still;
        self
    }

    /// Drops every press before this moment on [`clock`], for a step that comes under the pointer
    /// of a double click. A press counts by when it began, and nothing shows the wait.
    pub fn presses_from(mut self, from: Option<Instant>) -> Self {
        self.presses_from = from;
        self
    }
}

#[derive(Debug, Clone, Copy)]
struct Run {
    from: f32,
    start: Instant,
    length: Duration,
}

impl Run {
    fn out(from: f32, start: Instant) -> Self {
        Self { from, start, length: motion::length(OUT).mul_f32(from) }
    }

    fn back(from: f32, start: Instant) -> Self {
        Self { from, start, length: motion::length(IN).mul_f32(1.0 - from) }
    }

    fn alpha(&self, to: f32, now: Instant) -> f32 {
        self.from + (to - self.from) * progress(now, self.start, self.length)
    }

    fn ended(&self, now: Instant) -> bool {
        progress(now, self.start, self.length) >= 1.0
    }
}

#[derive(Debug, Clone, Copy)]
enum Phase<K> {
    Rest,
    /// The old content keeps the limits it had, so it does not move when the surface resizes.
    Out {
        leaving: K,
        limits: layout::Limits,
        run: Run,
    },
    In(Run),
}

#[derive(Debug)]
struct State<K> {
    step: K,
    subject: u64,
    limits: layout::Limits,
    phase: Phase<K>,
    alpha: f32,
    /// A press was dropped, so the next frame ends the fade. Until then the new step is not drawn
    /// and takes no press.
    pressed: bool,
}

impl<K: Copy + PartialEq> State<K> {
    fn rest(&mut self) {
        self.phase = Phase::Rest;
        self.alpha = 1.0;
        self.pressed = false;
    }

    fn advance(&mut self, now: Instant) {
        if motion::off() {
            self.phase = Phase::Rest;
        }
        if let Phase::Out { run, .. } = self.phase
            && run.ended(now)
        {
            self.phase = Phase::In(Run::back(0.0, run.start + run.length));
        }
        if let Phase::In(run) = self.phase
            && run.ended(now)
        {
            self.phase = Phase::Rest;
        }
        self.alpha = match self.phase {
            Phase::Rest => 1.0,
            Phase::Out { run, .. } => run.alpha(0.0, now),
            Phase::In(run) => run.alpha(1.0, now),
        };
    }

    fn turn(&mut self, step: K, now: Instant) {
        self.phase = match self.phase {
            Phase::Out { leaving, .. } if leaving == step => Phase::In(Run::back(self.alpha, now)),
            Phase::Out { .. } => self.phase,
            Phase::Rest | Phase::In(_) => Phase::Out {
                leaving: self.step,
                limits: self.limits,
                run: Run::out(self.alpha, now),
            },
        };
        self.step = step;
        self.advance(now);
    }

    fn leaving(&self) -> Option<(K, layout::Limits)> {
        match self.phase {
            Phase::Out { leaving, limits, .. } => Some((leaving, limits)),
            _ => None,
        }
    }

    fn cursor(&self, cursor: mouse::Cursor) -> mouse::Cursor {
        match self.phase {
            Phase::Out { .. } => mouse::Cursor::Unavailable,
            Phase::Rest | Phase::In(_) => cursor,
        }
    }
}

fn is_press(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Touch(touch::Event::FingerPressed { .. })
    )
}

fn is_click(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_))
            | Event::Touch(_)
    )
}

impl<K: Copy + PartialEq + 'static, Message> Widget<Message, Theme, Renderer>
    for FadeThrough<'_, K, Message>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State<K>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            step: self.step,
            subject: self.subject,
            limits: layout::Limits::NONE,
            phase: Phase::Rest,
            alpha: 1.0,
            pressed: false,
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    // The second child is the old content's, for as long as it fades out. A step always starts with
    // fresh state, so a press from before never acts on it.
    fn diff(&self, tree: &mut Tree) {
        let now = clock::now();
        let state = tree.state.downcast_mut::<State<K>>();
        state.advance(now);
        let mut old = if tree.children.len() > 1 { tree.children.pop() } else { None };
        if state.step == self.step {
            tree.diff_children(std::slice::from_ref(&self.content));
        } else {
            let content = tree.children.pop();
            tree.children
                .push(Tree::new(&self.content));
            if state.leaving().is_none() {
                old = content;
            }
        }
        let state = tree.state.downcast_mut::<State<K>>();
        if state.step != self.step {
            state.turn(self.step, now);
        }
        if self.still || state.subject != self.subject {
            state.rest();
        }
        state.subject = self.subject;
        if state.leaving().is_some() {
            tree.children.extend(old);
        }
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
        let state = tree.state.downcast_mut::<State<K>>();
        state.limits = *limits;
        let leaving = state.leaving();
        let mut trees = tree.children.iter_mut();
        let mut nodes = Vec::with_capacity(2);
        if let Some(tree) = trees.next() {
            nodes.push(
                self.content
                    .as_widget_mut()
                    .layout(tree, renderer, limits),
            );
        }
        let size = nodes
            .first()
            .map_or(Size::ZERO, layout::Node::size);
        if let (Some((step, limits)), Some(tree)) = (leaving, trees.next()) {
            let old = self.leaving.get_or_insert_with(|| {
                let old = (self.build)(step);
                tree.diff(&old);
                old
            });
            nodes.push(
                old.as_widget_mut()
                    .layout(tree, renderer, &limits),
            );
        }
        layout::Node::with_children(size, nodes)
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
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<State<K>>();
            if state.pressed {
                state.rest();
            }
            state.advance(*now);
            if !matches!(state.phase, Phase::Rest) {
                shell.request_redraw();
            }
            if state.leaving().is_none() {
                self.leaving = None;
                tree.children.truncate(1);
            }
            if let (Some(old), Some(tree), Some(layout)) = (
                &mut self.leaving,
                tree.children.get_mut(1),
                layout.children().nth(1),
            ) {
                // Its frames go on, but what it says does not count any more.
                let mut unsent = Vec::new();
                let mut own = Shell::new(&mut unsent);
                old.as_widget_mut().update(
                    tree,
                    event,
                    layout,
                    mouse::Cursor::Unavailable,
                    renderer,
                    &mut clipboard::Null,
                    &mut own,
                    viewport,
                );
                if own.is_layout_invalid() {
                    shell.invalidate_layout();
                }
            }
        }
        let state = tree.state.downcast_mut::<State<K>>();
        if state.leaving().is_some() && is_click(event) {
            if is_press(event) {
                state.pressed = true;
                shell.request_redraw();
            }
            return;
        }
        if is_press(event)
            && self
                .presses_from
                .is_some_and(|from| clock::now() < from)
        {
            return;
        }
        let cursor = state.cursor(cursor);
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
        let cursor = tree
            .state
            .downcast_ref::<State<K>>()
            .cursor(cursor);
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
        let state = tree.state.downcast_ref::<State<K>>();
        let mut layouts = layout.children();
        let cursor = state.cursor(cursor);
        let (content, index) = match state.phase {
            Phase::Rest | Phase::In(_) => (Some(&self.content), 0),
            Phase::Out { .. } => (self.leaving.as_ref(), 1),
        };
        let (Some(content), Some(tree), Some(layout)) = (
            content,
            tree.children.get(index),
            layouts.nth(index),
        ) else {
            return;
        };
        if state.alpha <= 0.0 {
            return;
        }
        let _faded = Faded::by(state.alpha);
        content.as_widget().draw(
            tree,
            renderer,
            theme,
            &renderer::Style { text_color: dim(style.text_color, state.alpha) },
            layout,
            cursor,
            viewport,
        );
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
            layout.children().next()?,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, K: Copy + PartialEq + 'static, Message: 'a> From<FadeThrough<'a, K, Message>>
    for Element<'a, Message>
where
    K: 'a,
{
    fn from(fade: FadeThrough<'a, K, Message>) -> Self {
        Element::new(fade)
    }
}
