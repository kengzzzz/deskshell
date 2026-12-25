//! Puts the date, the clock and a step at a fraction of the surface's height, and closes them up on
//! a short surface.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, overlay, renderer};
use iced::font::Weight;
use iced::widget::text::LineHeight;
use iced::{Color, Element, Event, Font, Length, Rectangle, Renderer, Size, Theme, Vector, mouse};

use super::{CHIP_HEIGHT, spaced_line};

const TOP: f32 = 0.21;
const TOP_MIN: f32 = 48.0;
const DATE_GAP: f32 = 8.0;
const CLOCK: f32 = 280.0;
const CLOCK_MIN: f32 = 64.0;
const CLOCK_SPACING: f32 = -6.0 / CLOCK;
/// iced's own. Digits fill about 0.7 of their size, so most of the rest is a gap too.
const LINE: f32 = 1.3;
const LINE_MIN: f32 = 0.75;
const STEP_GAP: f32 = 48.0;
const STEP_GAP_MIN: f32 = 24.0;
/// The chips and the power buttons with their margin, and a gap above them.
const FOOT: f32 = 64.0 + CHIP_HEIGHT + 12.0;

/// Where the pieces go. Empty space gives way first, then the gaps, then the clock.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    top: f32,
    clock: Clock,
    gap: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Clock {
    size: f32,
    line: f32,
}

impl Fit {
    fn new(height: f32, date: f32, step: f32) -> Self {
        let room = height - FOOT - step - DATE_GAP - date;
        let loose = CLOCK * LINE + STEP_GAP;
        let tight = CLOCK * LINE_MIN + STEP_GAP_MIN;
        let top = (height * TOP)
            .round()
            .min((room - loose).floor().max(TOP_MIN));
        let rest = room - top;
        let squeeze = ((loose - rest) / (loose - tight)).clamp(0.0, 1.0);
        Self {
            top,
            clock: Clock {
                size: ((rest - STEP_GAP_MIN) / LINE_MIN).clamp(CLOCK_MIN, CLOCK),
                line: LINE - (LINE - LINE_MIN) * squeeze,
            },
            gap: STEP_GAP - (STEP_GAP - STEP_GAP_MIN) * squeeze,
        }
    }
}

// An iced column would squeeze the content to fit a short screen.
pub struct OffsetTop<'a, Message> {
    /// The date, the clock and the step.
    content: [Element<'a, Message>; 3],
    time: &'a str,
    font: Font,
    color: Color,
    clock: Clock,
    step_height: f32,
}

/// `step_height` is what the tallest step needs. All steps leave the same room, so the clock never
/// moves between them.
pub fn offset_top<'a, Message: 'a>(
    theme: &crate::Theme,
    date: impl Into<Element<'a, Message>>,
    time: &'a str,
    step: impl Into<Element<'a, Message>>,
    step_height: f32,
) -> OffsetTop<'a, Message> {
    let (font, color) = (
        theme.font(Weight::Semibold),
        theme.colors.text_primary,
    );
    let clock = Clock { size: CLOCK, line: LINE };
    OffsetTop {
        content: [date.into(), clock.view(time, font, color), step.into()],
        time,
        font,
        color,
        clock,
        step_height,
    }
}

impl Clock {
    fn view<'a, Message: 'a>(
        self,
        time: &'a str,
        font: Font,
        color: Color,
    ) -> Element<'a, Message> {
        let line = LineHeight::Relative(self.line);
        spaced_line(
            time,
            font,
            self.size,
            line,
            self.size * CLOCK_SPACING,
            color,
        )
    }
}

impl<'a, Message: 'a> Widget<Message, Theme, Renderer> for OffsetTop<'a, Message> {
    fn children(&self) -> Vec<Tree> {
        self.content
            .iter()
            .map(Tree::new)
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.content);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.max();
        let unbounded = layout::Limits::new(Size::ZERO, Size::new(size.width, f32::INFINITY));
        let [date, clock, step] = &mut self.content;
        let [date_tree, clock_tree, step_tree] = &mut tree.children[..] else {
            return layout::Node::new(size);
        };
        let date = date
            .as_widget_mut()
            .layout(date_tree, renderer, &unbounded);
        let fit = Fit::new(size.height, date.size().height, self.step_height);
        if fit.clock != self.clock {
            self.clock = fit.clock;
            *clock = fit
                .clock
                .view(self.time, self.font, self.color);
            clock_tree.diff(&*clock);
        }
        let clock = clock
            .as_widget_mut()
            .layout(clock_tree, renderer, &unbounded);
        let step = step
            .as_widget_mut()
            .layout(step_tree, renderer, &unbounded);
        let mut below = 0.0;
        let mut place = |node: layout::Node, gap: f32| {
            let Size { width, height } = node.size();
            let at = ((size.width - width) / 2.0, fit.top + below);
            below += height + gap;
            node.move_to(at)
        };
        let nodes = vec![place(date, DATE_GAP), place(clock, fit.gap), place(step, 0.0)];
        layout::Node::with_children(size, nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        for ((child, tree), layout) in self
            .content
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child
                .as_widget_mut()
                .operate(tree, layout, renderer, operation);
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
        for ((child, tree), layout) in self
            .content
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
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
        for ((child, tree), layout) in self
            .content
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            child.as_widget().draw(
                tree, renderer, theme, style, layout, cursor, viewport,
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
        self.content
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, tree), layout)| {
                child
                    .as_widget()
                    .mouse_interaction(tree, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        overlay::from_children(
            &mut self.content,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<OffsetTop<'a, Message>> for Element<'a, Message> {
    fn from(offset: OffsetTop<'a, Message>) -> Self {
        Element::new(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATE: f32 = 33.8;

    #[test]
    fn a_short_surface_takes_empty_space_then_gaps_then_the_clock() {
        let full = Clock { size: CLOCK, line: LINE };
        for step in [198.0, 248.6] {
            let mut before = Fit::new(1600.0, DATE, step);
            for height in (540..1600)
                .rev()
                .map(|height| height as f32)
            {
                let fit = Fit::new(height, DATE, step);
                let Fit { top, clock, gap } = fit;
                let bottom = top + DATE + DATE_GAP + clock.size * clock.line + gap + step;
                assert!(
                    bottom <= height - FOOT + 0.01,
                    "{height}: {fit:?}"
                );
                if top > TOP_MIN {
                    assert_eq!((clock, gap), (full, STEP_GAP), "{height}");
                }
                if gap > STEP_GAP_MIN {
                    assert_eq!(clock.size, CLOCK, "{height}");
                }
                assert!(
                    top <= before.top
                        && gap <= before.gap
                        && clock.line <= before.clock.line
                        && clock.size <= before.clock.size,
                    "{height}: {before:?} to {fit:?}"
                );
                if bottom < height - FOOT - 1.0 {
                    assert_eq!(top, (height * TOP).round(), "{height}");
                }
                before = fit;
            }
        }
    }

    #[test]
    fn a_tall_surface_keeps_the_full_layout() {
        let full = |height: f32| Fit {
            top: (height * TOP).round(),
            clock: Clock { size: CLOCK, line: LINE },
            gap: STEP_GAP,
        };
        for (step, from) in [(198.0, 977), (248.6, 1042)] {
            for height in from..2200 {
                let height = height as f32;
                assert_eq!(
                    Fit::new(height, DATE, step),
                    full(height),
                    "{height}"
                );
            }
            let below = (from - 1) as f32;
            assert_ne!(
                Fit::new(below, DATE, step),
                full(below),
                "the first height is {from}"
            );
        }
    }
}
