//! Colours that ease to a new value in a widget's tree state.

use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay, renderer};
use iced::{
    Color, Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector, mouse, window,
};

use crate::anim::{Easing, Lerp, Tween, clock, motion};
use crate::pressable::mix;

/// New colours come in over `motion::SHORT` from the rebuild that brings them. A change of the
/// motion settings ends an ease that runs.
#[derive(Debug)]
pub struct Tints<const N: usize> {
    run: Tween<Mixed<N>>,
    motion: motion::State,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Mixed<const N: usize>([Color; N]);

impl<const N: usize> Lerp for Mixed<N> {
    fn lerp(self, to: Self, t: f32) -> Self {
        Self(std::array::from_fn(|at| {
            mix(self.0[at], to.0[at], t)
        }))
    }
}

impl<const N: usize> Tints<N> {
    pub fn new(colors: [Color; N]) -> Self {
        Self {
            run: Tween::new(Mixed(colors), motion::SHORT, Easing::Linear),
            motion: motion::current(),
        }
    }

    /// For a widget's `diff`, on every rebuild.
    pub fn aim(&mut self, colors: [Color; N]) {
        let before = std::mem::replace(&mut self.motion, motion::current());
        if before != self.motion {
            self.run.jump(self.run.target());
        }
        self.run
            .set(Mixed(colors), clock::now());
    }

    pub fn jump(&mut self, colors: [Color; N]) {
        self.run.jump(Mixed(colors));
    }

    /// True while the next frame changes a colour.
    pub fn settle(&mut self, now: Instant) -> bool {
        self.run.settle(now)
    }

    pub fn colors(&self) -> [Color; N] {
        self.run.value().0
    }

    pub fn moving(&self) -> bool {
        self.run.moving()
    }
}

/// The colour of the texts and icons in it that set none.
pub struct Ink<'a, Message> {
    content: Element<'a, Message>,
    color: Color,
}

pub fn ink<'a, Message>(
    content: impl Into<Element<'a, Message>>,
    color: Color,
) -> Ink<'a, Message> {
    Ink { content: content.into(), color }
}

impl<Message> Widget<Message, Theme, Renderer> for Ink<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Tints<1>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Tints::new([self.color]))
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
        tree.state
            .downcast_mut::<Tints<1>>()
            .aim([self.color]);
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
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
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
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if let Event::Window(window::Event::RedrawRequested(now)) = event
            && tree
                .state
                .downcast_mut::<Tints<1>>()
                .settle(*now)
        {
            shell.request_redraw();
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
        self.content
            .as_widget()
            .mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let [text_color] = tree
            .state
            .downcast_ref::<Tints<1>>()
            .colors();
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            &renderer::Style { text_color },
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
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<Ink<'a, Message>> for Element<'a, Message> {
    fn from(ink: Ink<'a, Message>) -> Self {
        Element::new(ink)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const DARK: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.1 };
    const BRIGHT: Color = Color { r: 0.8, g: 0.9, b: 1.0, a: 0.9 };

    fn close(a: Color, b: Color) -> bool {
        [a.r - b.r, a.g - b.g, a.b - b.b, a.a - b.a]
            .into_iter()
            .all(|gap| gap.abs() < 1e-3)
    }

    #[test]
    fn a_new_colour_comes_in_over_short() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let start = Instant::now();
        let mut tints = Tints::new([DARK, Color::BLACK]);
        clock::at(start, || tints.aim([DARK, Color::BLACK]));
        assert!(!tints.moving() && !tints.settle(start));
        clock::at(start, || {
            tints.aim([BRIGHT, Color::BLACK]);
        });
        assert_eq!(tints.colors(), [DARK, Color::BLACK]);
        assert!(tints.settle(start + motion::SHORT / 2));
        let [half, black] = tints.colors();
        assert!(
            close(half, mix(DARK, BRIGHT, 0.5)) && (half.a - 0.5).abs() < 1e-3,
            "{half:?}"
        );
        assert_eq!(black, Color::BLACK);
        assert!(!tints.settle(start + motion::SHORT));
        assert_eq!(tints.colors(), [BRIGHT, Color::BLACK]);
    }

    #[test]
    fn a_colour_that_turns_back_starts_from_where_it_is() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let start = Instant::now();
        let turn = start + motion::SHORT / 4;
        let mut tints = Tints::new([DARK]);
        clock::at(start, || tints.aim([BRIGHT]));
        tints.settle(turn);
        let [at_turn] = tints.colors();
        clock::at(turn, || tints.aim([DARK]));
        assert!(tints.settle(turn));
        assert!(close(tints.colors()[0], at_turn));
        assert!(!tints.settle(turn + motion::SHORT));
        assert_eq!(tints.colors(), [DARK]);
    }

    #[test]
    fn no_frames_show_the_end_in_the_first_one() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let start = Instant::now();
        let mut tints = Tints::new([DARK]);
        clock::at(start, || tints.aim([BRIGHT]));
        assert!(!tints.settle(start + Duration::from_secs(9)));
        assert_eq!(tints.colors(), [BRIGHT]);
    }

    #[test]
    fn motion_off_jumps_and_a_change_of_motion_ends_the_ease() {
        let start = Instant::now();
        let _motion = motion::isolate(motion::State { scale: 1.0, on: false });
        let mut tints = Tints::new([DARK]);
        clock::at(start, || tints.aim([BRIGHT]));
        assert_eq!(tints.colors(), [BRIGHT]);
        assert!(!tints.settle(start));
        for scale in [0.0, 1.0] {
            motion::set_on(true);
            motion::set_scale(100.0);
            let mut tints = Tints::new([DARK]);
            clock::at(start, || tints.aim([BRIGHT]));
            assert!(tints.settle(start + Duration::from_secs(1)));
            motion::set_scale(scale);
            clock::at(start, || tints.aim([BRIGHT]));
            assert_eq!(tints.colors(), [BRIGHT], "{scale}");
            assert!(!tints.settle(start + Duration::from_secs(1)));
        }
    }
}
