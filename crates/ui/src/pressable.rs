//! A button that draws its own hover and press tints, and the tint state other widgets share.

use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::{
    Border, Color, Element, Event, Length, Padding, Rectangle, Renderer, Size, Theme, Vector,
    mouse, touch, window,
};

use crate::anim::{Easing, Tween, motion};
use crate::ease::Tints;

/// False drops the fade-out on the six full-output panels, in case their frames turn out too
/// slow.
pub const FULL_OUTPUT_FADE: bool = true;

const PRESS: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.07 };
const PRESS_ON_BRIGHT: Color = Color { r: 0.05, g: 0.08, b: 0.14, a: 0.14 };
const BRIGHT: f32 = 0.7;

fn press_tint(hover: Color) -> Color {
    let luminance = 0.2126 * hover.r + 0.7152 * hover.g + 0.0722 * hover.b;
    if luminance * hover.a > BRIGHT { PRESS_ON_BRIGHT } else { PRESS }
}

pub(crate) fn mix(from: Color, to: Color, t: f32) -> Color {
    if t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    blend(from, from.a * (1.0 - t), to, to.a * t)
}

fn over(base: Color, top: Color, opacity: f32) -> Color {
    let cover = top.a * opacity;
    if cover <= 0.0 { base } else { blend(base, base.a * (1.0 - cover), top, cover) }
}

/// Weighted by alpha, so a fade to a transparent colour does not pass through its black.
fn blend(from: Color, from_alpha: f32, to: Color, to_alpha: f32) -> Color {
    let a = from_alpha + to_alpha;
    if a <= 0.0 {
        return Color::TRANSPARENT;
    }
    let channel = |from: f32, to: f32| (from * from_alpha + to * to_alpha) / a;
    Color { r: channel(from.r, to.r), g: channel(from.g, to.g), b: channel(from.b, to.b), a }
}

fn same_look([a, b]: [Color; 2]) -> bool {
    let (a, b) = (a.into_rgba8(), b.into_rgba8());
    a == b || (a[3] == 0 && b[3] == 0)
}

/// Hover and press as two levels in a widget's tree state. Both come on at once and fade out
/// over `motion::QUICK`.
#[derive(Debug, Clone)]
pub struct StateLayer {
    hover: Tween<f32>,
    press: Tween<f32>,
}

impl Default for StateLayer {
    fn default() -> Self {
        let rest = Tween::new(0.0, motion::QUICK, Easing::Linear);
        Self { hover: rest.clone(), press: rest }
    }
}

impl StateLayer {
    /// Takes every event the widget gets. True means the widget must ask for a frame.
    pub fn update(&mut self, event: &Event, hovered: bool, pressed: bool, fade_out: bool) -> bool {
        let frame = match event {
            Event::Window(window::Event::RedrawRequested(now)) => Some(*now),
            _ => None,
        };
        let changed = aim(&mut self.hover, hovered, fade_out, frame)
            | aim(&mut self.press, pressed, fade_out, frame);
        match frame {
            Some(now) => self.hover.settle(now) | self.press.settle(now),
            // Asked again during a fade, in case the last request was lost to a rebuild.
            None => changed || self.hover.moving() || self.press.moving(),
        }
    }

    pub fn drop_hover(&mut self) {
        self.hover.jump(0.0);
    }

    pub fn mix(&self, rest: Color, hover: Color) -> Color {
        mix(rest, hover, self.hover.value())
    }

    /// [`StateLayer::mix`] with the press tint on top. A bright `hover` darkens under a press,
    /// every other one gets lighter.
    pub fn tint(&self, rest: Color, hover: Color) -> Color {
        self.press_on(self.mix(rest, hover), press_tint(hover))
    }

    fn press_on(&self, base: Color, tint: Color) -> Color {
        over(base, tint, self.press.value())
    }
}

// The clock starts at the event and not at the next frame, so a covered surface finds the tint
// gone when its frames resume.
fn aim(level: &mut Tween<f32>, on: bool, fade_out: bool, frame: Option<Instant>) -> bool {
    let target = if on { 1.0 } else { 0.0 };
    if on || !fade_out {
        let changed = level.value() != target;
        level.jump(target);
        return changed;
    }
    if level.target() == target {
        return false;
    }
    level.set(target, frame.unwrap_or_else(Instant::now));
    true
}

/// The [`StateLayer`] of a list row, which can also be the selected one.
#[derive(Debug, Clone, Default)]
pub struct RowLayer {
    layer: StateLayer,
    hovered: bool,
    held: bool,
    left_selected: bool,
}

impl RowLayer {
    /// `over` is whether the pointer is over the row. True means the row must ask for a frame.
    pub fn update(&mut self, event: &Event, over: bool, selected: bool, fade_out: bool) -> bool {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => self.point(over, selected),
            Event::Mouse(mouse::Event::CursorLeft) => {
                self.point(false, selected);
                self.held = false;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => self.held = over,
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => self.held = false,
            // The selection colour hides the fade, and a key that moves it on must not show the
            // rest.
            Event::Window(window::Event::RedrawRequested(_)) if selected && !self.hovered => {
                self.layer.drop_hover();
            }
            _ => {}
        }
        self.layer
            .update(event, self.hovered, self.held && over, fade_out)
    }

    fn point(&mut self, over: bool, selected: bool) {
        if over != self.hovered {
            self.hovered = over;
            self.left_selected = !over && selected;
        }
    }

    pub fn fill(&self, selected: bool, selected_color: Color, hovered_color: Color) -> Color {
        let rest = if selected { selected_color } else { Color::TRANSPARENT };
        let lit = if selected || self.left_selected { selected_color } else { hovered_color };
        self.layer.tint(rest, lit)
    }
}

enum OnPress<'a, Message> {
    Direct(Message),
    With(Box<dyn Fn() -> Message + 'a>),
}

/// Fires when the press is released over it, as iced's `button` does. Without an `on_press` or an
/// `on_hover` it is disabled and shows no tint.
pub struct Pressable<'a, Message> {
    content: Element<'a, Message>,
    on_press: Option<OnPress<'a, Message>>,
    on_hover: Option<Box<dyn Fn(bool) -> Message + 'a>>,
    width: Length,
    height: Length,
    padding: Padding,
    fill: Option<[Color; 2]>,
    ink: Option<[Color; 2]>,
    border: Border,
    fade_out: bool,
    ease: bool,
}

pub fn pressable<'a, Message>(content: impl Into<Element<'a, Message>>) -> Pressable<'a, Message> {
    let content = content.into();
    let size = content.as_widget().size_hint();
    Pressable {
        content,
        on_press: None,
        on_hover: None,
        width: size.width.fluid(),
        height: size.height.fluid(),
        padding: Padding::ZERO,
        fill: None,
        ink: None,
        border: Border::default(),
        fade_out: true,
        ease: false,
    }
}

impl<'a, Message> Pressable<'a, Message> {
    pub fn on_press(self, message: Message) -> Self {
        self.on_press_maybe(Some(message))
    }

    pub fn on_press_maybe(mut self, message: Option<Message>) -> Self {
        self.on_press = message.map(OnPress::Direct);
        self
    }

    pub fn on_press_with(mut self, message: impl Fn() -> Message + 'a) -> Self {
        self.on_press = Some(OnPress::With(Box::new(message)));
        self
    }

    /// Shows the hover without an `on_press` too, and tells when the tint comes on and goes.
    pub fn on_hover(mut self, on_hover: impl Fn(bool) -> Message + 'a) -> Self {
        self.on_hover = Some(Box::new(on_hover));
        self
    }

    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }

    pub fn fill(mut self, rest: Color, hover: Color) -> Self {
        self.fill = Some([rest, hover]);
        self
    }

    /// The text colour for content that sets none. Without a fill it also carries the press.
    pub fn ink(mut self, rest: Color, hover: Color) -> Self {
        self.ink = Some([rest, hover]);
        self
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.border.radius = radius.into();
        self
    }

    pub fn outline(mut self, width: f32, color: Color) -> Self {
        self.border.width = width;
        self.border.color = color;
        self
    }

    pub fn fade_out(mut self, fade_out: bool) -> Self {
        self.fade_out = fade_out;
        self
    }

    /// A new fill and ink come in over `motion::SHORT`.
    pub fn ease(mut self) -> Self {
        self.ease = true;
        self
    }

    /// The press tint is the last one. It eases with the rest, because one picked by a colour on
    /// its way would flip from dark to light in the middle.
    fn tints(&self) -> [Color; 5] {
        let [rest, hover] = self
            .fill
            .unwrap_or([Color::TRANSPARENT; 2]);
        let [ink, hover_ink] = self
            .ink
            .unwrap_or([Color::TRANSPARENT; 2]);
        let press = press_tint(if self.fill.is_some() { hover } else { hover_ink });
        [rest, hover, ink, hover_ink, press]
    }

    fn hover_shows(&self) -> bool {
        [self.fill, self.ink]
            .into_iter()
            .flatten()
            .any(|colors| !same_look(colors))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Mouse,
    Finger,
}

#[derive(Debug, Default)]
struct State {
    held: Option<Held>,
    hovered: bool,
    layer: StateLayer,
    tints: Option<Tints<5>>,
}

impl<Message: Clone> Widget<Message, Theme, Renderer> for Pressable<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            tints: self
                .ease
                .then(|| Tints::new(self.tints())),
            ..State::default()
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
        if let Some(tints) = &mut tree.state.downcast_mut::<State>().tints {
            tints.aim(self.tints());
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::padded(
            limits,
            self.width,
            self.height,
            self.padding,
            |limits| {
                self.content
                    .as_widget_mut()
                    .layout(&mut tree.children[0], renderer, limits)
            },
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            if let Some(child) = layout.children().next() {
                self.content.as_widget_mut().operate(
                    &mut tree.children[0],
                    child,
                    renderer,
                    operation,
                );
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
        if let Some(child) = layout.children().next() {
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                child,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
        let state = tree.state.downcast_mut::<State>();
        let captured = shell.is_event_captured();
        let inside = cursor.is_over(layout.bounds());
        let over = self.on_press.is_some() && inside;
        let pressed = match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => Some(Held::Mouse),
            Event::Touch(touch::Event::FingerPressed { .. }) => Some(Held::Finger),
            _ => None,
        };
        match event {
            _ if pressed.is_some() => {
                if over && !captured {
                    state.held = pressed;
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. }) => {
                if state.held.take().is_some()
                    && !captured
                    && let Some(on_press) = &self.on_press
                {
                    if over {
                        shell.publish(match on_press {
                            OnPress::Direct(message) => message.clone(),
                            OnPress::With(message) => message(),
                        });
                    }
                    shell.capture_event();
                }
            }
            Event::Touch(touch::Event::FingerLost { .. }) => state.held = None,
            // A held button keeps the pointer on its surface, so after a leave the release
            // will not come.
            Event::Mouse(mouse::Event::CursorLeft) => {
                state
                    .held
                    .take_if(|held| *held == Held::Mouse);
            }
            _ => {}
        }
        let enabled = self.on_press.is_some() || self.on_hover.is_some();
        let hovered = inside && enabled && self.hover_shows();
        if state.layer.update(
            event,
            hovered,
            over && state.held.is_some(),
            self.fade_out && enabled,
        ) {
            shell.request_redraw();
        }
        if let Some(on_hover) = &self.on_hover
            && state.hovered != hovered
        {
            state.hovered = hovered;
            shell.publish(on_hover(hovered));
        }
        if let Event::Window(window::Event::RedrawRequested(now)) = event
            && let Some(tints) = &mut state.tints
            && tints.settle(*now)
        {
            shell.request_redraw();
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
        let State { layer, tints, .. } = tree.state.downcast_ref::<State>();
        let [rest, hover, ink, hover_ink, press] = match tints {
            Some(tints) => tints.colors(),
            None => self.tints(),
        };
        let fill = match self.fill {
            Some(_) => layer.press_on(layer.mix(rest, hover), press),
            None => Color::TRANSPARENT,
        };
        if fill.a > 0.0 || self.border.width > 0.0 {
            <Renderer as renderer::Renderer>::fill_quad(
                renderer,
                Quad {
                    bounds: layout.bounds(),
                    border: Border {
                        color: crate::fade_through::ink(self.border.color),
                        ..self.border
                    },
                    ..Quad::default()
                },
                crate::fade_through::ink(fill),
            );
        }
        let text_color = match self.ink {
            Some(_) if self.fill.is_none() => {
                crate::fade_through::ink(layer.press_on(layer.mix(ink, hover_ink), press))
            }
            Some(_) => crate::fade_through::ink(layer.mix(ink, hover_ink)),
            None => style.text_color,
        };
        if let Some(child) = layout.children().next() {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                &renderer::Style { text_color },
                child,
                cursor,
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
        if self.on_press.is_some() && cursor.is_over(layout.bounds()) {
            return mouse::Interaction::Pointer;
        }
        layout
            .children()
            .next()
            .map_or_else(mouse::Interaction::default, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(
                        &tree.children[0],
                        child,
                        cursor,
                        viewport,
                        renderer,
                    )
            })
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let child = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: Clone + 'a> From<Pressable<'a, Message>> for Element<'a, Message> {
    fn from(pressable: Pressable<'a, Message>) -> Self {
        Element::new(pressable)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use iced::Point;

    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const HOVER: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.1 };
    const SELECTED: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.2 };
    const MOVED: Event = Event::Mouse(mouse::Event::CursorMoved { position: Point::ORIGIN });
    const LEFT: Event = Event::Mouse(mouse::Event::CursorLeft);
    const PRESSED: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    const RELEASED: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

    fn frame(now: Instant) -> Event {
        Event::Window(window::Event::RedrawRequested(now))
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn hover_comes_on_at_once_and_fades_out() {
        let start = Instant::now();
        let mut layer = StateLayer::default();
        let at = |layer: &mut StateLayer, hovered, ms| {
            let asks = layer.update(&frame(start + ms * MS), hovered, false, true);
            (layer.tint(Color::TRANSPARENT, HOVER).a, asks)
        };
        assert_eq!(
            at(&mut layer, true, 0),
            (0.1, false),
            "full in one frame"
        );
        assert_eq!(
            at(&mut layer, false, 100),
            (0.1, true),
            "the fade starts full"
        );
        let (half, asks) = at(&mut layer, false, 145);
        assert!(
            close(half, 0.05) && asks,
            "linear, {half} half way"
        );
        assert_eq!(
            at(&mut layer, false, 190),
            (0.0, false),
            "and then rests"
        );
        assert_eq!(at(&mut layer, false, 200), (0.0, false));
    }

    #[test]
    fn an_event_during_the_fade_asks_for_the_next_frame_again() {
        let start = Instant::now();
        let mut layer = StateLayer::default();
        layer.update(&frame(start), true, false, true);
        layer.update(&frame(start), false, false, true);
        assert!(layer.update(&MOVED, false, false, true));
        layer.update(&frame(start + 90 * MS), false, false, true);
        assert!(!layer.update(&MOVED, false, false, true));
    }

    #[test]
    fn a_return_during_the_fade_is_full_again() {
        let start = Instant::now();
        let mut layer = StateLayer::default();
        layer.update(&frame(start), true, false, true);
        layer.update(&frame(start), false, false, true);
        layer.update(&frame(start + 60 * MS), false, false, true);
        assert!(
            layer.update(&MOVED, true, false, true),
            "the return asks for a frame"
        );
        assert_eq!(layer.tint(Color::TRANSPARENT, HOVER), HOVER);
        assert!(!layer.update(&frame(start + 61 * MS), true, false, true));
    }

    #[test]
    fn press_comes_on_at_once_and_fades_back_to_hover() {
        let start = Instant::now();
        let mut layer = StateLayer::default();
        layer.update(&frame(start), true, false, true);
        assert!(
            layer.update(&PRESSED, true, true, true),
            "a press asks for a frame"
        );
        let pressed = layer.tint(Color::TRANSPARENT, HOVER).a;
        assert!(close(pressed, 0.1 + 0.07 * 0.9), "{pressed}");
        assert!(
            !layer.update(&frame(start), true, true, true),
            "a held press rests"
        );
        assert!(layer.update(&frame(start), true, false, true));
        assert!(!layer.update(&frame(start + 90 * MS), true, false, true));
        assert_eq!(layer.tint(Color::TRANSPARENT, HOVER), HOVER);
    }

    #[test]
    fn a_leave_without_frames_is_over_when_they_resume() {
        let mut layer = StateLayer::default();
        layer.update(&MOVED, true, true, true);
        assert!(layer.update(&LEFT, false, false, true));
        let resumed = Instant::now() + motion::QUICK;
        assert!(!layer.update(&frame(resumed), false, false, true));
        assert_eq!(
            layer.tint(Color::TRANSPARENT, HOVER),
            Color::TRANSPARENT
        );
    }

    #[test]
    fn without_the_fade_out_one_frame_ends_it() {
        let mut layer = StateLayer::default();
        layer.update(&MOVED, true, true, false);
        assert!(layer.update(&LEFT, false, false, false));
        assert!(!layer.update(&frame(Instant::now()), false, false, false));
        assert_eq!(
            layer.tint(Color::TRANSPARENT, HOVER),
            Color::TRANSPARENT
        );
    }

    #[test]
    fn a_press_lightens_glass_and_darkens_a_bright_fill() {
        let mut layer = StateLayer::default();
        layer.update(&PRESSED, true, true, true);
        let colors = crate::Theme::default().colors;
        for glass in [
            colors.container,
            colors.container_high,
            colors.container_highest,
            colors.accent_container,
            colors.danger_container,
            colors.glass_dense,
        ] {
            let pressed = layer.tint(glass, glass);
            assert!(pressed.a > glass.a, "{glass:?}");
            assert!(
                pressed.r >= glass.r && pressed.g >= glass.g,
                "{glass:?}"
            );
        }
        for bright in [colors.accent, colors.danger, colors.warning, colors.success] {
            let pressed = layer.tint(bright, bright);
            assert!(pressed.g < bright.g - 0.05, "{bright:?}");
            assert!(pressed.a >= bright.a, "{bright:?}");
        }
    }

    #[test]
    fn a_half_faded_tint_keeps_its_hue() {
        let red = Color { r: 1.0, g: 0.4, b: 0.5, a: 0.2 };
        let half = mix(Color::TRANSPARENT, red, 0.5);
        assert!(close(half.r, 1.0) && close(half.g, 0.4) && close(half.a, 0.1));
        assert_eq!(mix(HOVER, red, 0.0), HOVER);
        assert_eq!(mix(HOVER, red, 1.0), red);
        assert_eq!(over(red, PRESS, 0.0), red);
    }

    #[test]
    fn a_hover_that_looks_the_same_does_not_count() {
        let glass = crate::Theme::default()
            .colors
            .container_high;
        let white = Color { a: 0.12, ..Color::WHITE };
        assert!(same_look([
            glass,
            crate::theme::tint(glass, white)
        ]));
        assert!(same_look([
            Color::TRANSPARENT,
            Color { a: 0.0, ..Color::WHITE }
        ]));
        assert!(!same_look([Color::TRANSPARENT, HOVER]));
    }

    fn row_alpha(row: &RowLayer, selected: bool) -> f32 {
        row.fill(selected, SELECTED, HOVER).a
    }

    #[test]
    fn a_row_the_pointer_leaves_fades_out() {
        let start = Instant::now();
        let mut row = RowLayer::default();
        assert!(row.update(&MOVED, true, false, true));
        assert_eq!(row_alpha(&row, false), 0.1);
        assert!(row.update(&MOVED, false, false, true));
        let left = Instant::now();
        assert!(row.update(&frame(start), false, false, true));
        assert_eq!(row_alpha(&row, false), 0.1);
        assert!(!row.update(&frame(left + motion::QUICK), false, false, true));
        assert_eq!(row_alpha(&row, false), 0.0);
    }

    #[test]
    fn a_selection_that_follows_the_pointer_fades_on_the_row_it_left() {
        let start = Instant::now();
        let mut row = RowLayer::default();
        row.update(&MOVED, true, false, true);
        row.update(&frame(start), true, true, true);
        assert_eq!(row_alpha(&row, true), 0.2);
        assert!(row.update(&MOVED, false, true, true));
        assert!(row.update(&frame(start), false, false, true));
        assert_eq!(
            row_alpha(&row, false),
            0.2,
            "from the selection colour"
        );
        let end = Instant::now() + motion::QUICK;
        assert!(!row.update(&frame(end), false, false, true));
        assert_eq!(row_alpha(&row, false), 0.0);
    }

    #[test]
    fn a_selection_moved_by_a_key_jumps() {
        let start = Instant::now();
        let mut away = RowLayer::default();
        assert!(!away.update(&frame(start), false, true, true));
        assert_eq!(row_alpha(&away, true), 0.2);
        assert!(!away.update(&frame(start), false, false, true));
        assert_eq!(
            row_alpha(&away, false),
            0.0,
            "away from the pointer"
        );

        let mut under = RowLayer::default();
        under.update(&MOVED, true, false, true);
        under.update(&frame(start), true, true, true);
        assert!(!under.update(&frame(start), true, false, true));
        assert_eq!(row_alpha(&under, false), 0.1, "under the pointer");
    }

    #[test]
    fn a_still_selected_row_does_not_fade_under_its_selection() {
        let start = Instant::now();
        let mut row = RowLayer::default();
        row.update(&MOVED, true, true, true);
        row.update(&frame(start), true, true, true);
        assert!(row.update(&LEFT, false, true, true));
        assert!(!row.update(&frame(start), false, true, true));
        assert_eq!(row_alpha(&row, true), 0.2);
        assert_eq!(
            row_alpha(&row, false),
            0.0,
            "a key right after shows no rest"
        );
    }

    #[test]
    fn a_row_shows_a_press_while_it_is_held() {
        let start = Instant::now();
        let mut row = RowLayer::default();
        row.update(&MOVED, true, true, true);
        assert!(row.update(&PRESSED, true, true, true));
        assert!(row_alpha(&row, true) > 0.25);
        assert!(!row.update(&frame(start), true, true, true));
        assert!(row.update(&RELEASED, true, true, true));
        let end = Instant::now() + motion::QUICK;
        assert!(!row.update(&frame(end), true, true, true));
        assert_eq!(row_alpha(&row, true), 0.2);
        assert!(
            !row.update(&PRESSED, false, true, true),
            "a press elsewhere"
        );
    }
}
