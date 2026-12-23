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

fn mix(from: Color, to: Color, t: f32) -> Color {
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
            None => changed,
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
        over(
            self.mix(rest, hover),
            press_tint(hover),
            self.press.value(),
        )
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

/// Fires when the press is released over it, as iced's `button` does. Without an `on_press` it
/// is disabled and shows no tint.
pub struct Pressable<'a, Message> {
    content: Element<'a, Message>,
    on_press: Option<OnPress<'a, Message>>,
    width: Length,
    height: Length,
    padding: Padding,
    fill: Option<[Color; 2]>,
    ink: Option<[Color; 2]>,
    border: Border,
    fade_out: bool,
}

pub fn pressable<'a, Message>(content: impl Into<Element<'a, Message>>) -> Pressable<'a, Message> {
    let content = content.into();
    let size = content.as_widget().size_hint();
    Pressable {
        content,
        on_press: None,
        width: size.width.fluid(),
        height: size.height.fluid(),
        padding: Padding::ZERO,
        fill: None,
        ink: None,
        border: Border::default(),
        fade_out: true,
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
    layer: StateLayer,
}

impl<Message: Clone> Widget<Message, Theme, Renderer> for Pressable<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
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
        let over = self.on_press.is_some() && cursor.is_over(layout.bounds());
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
        if state.layer.update(
            event,
            over && self.hover_shows(),
            over && state.held.is_some(),
            self.fade_out && self.on_press.is_some(),
        ) {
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
        let layer = &tree.state.downcast_ref::<State>().layer;
        let fill = self
            .fill
            .map_or(Color::TRANSPARENT, |[rest, hover]| {
                layer.tint(rest, hover)
            });
        if fill.a > 0.0 || self.border.width > 0.0 {
            <Renderer as renderer::Renderer>::fill_quad(
                renderer,
                Quad { bounds: layout.bounds(), border: self.border, ..Quad::default() },
                fill,
            );
        }
        let text_color = match self.ink {
            Some([rest, hover]) if self.fill.is_none() => layer.tint(rest, hover),
            Some([rest, hover]) => layer.mix(rest, hover),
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
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.on_press.is_some() && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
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
