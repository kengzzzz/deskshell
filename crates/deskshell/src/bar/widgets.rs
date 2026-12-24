//! The bar's own widgets: hover spots, the bracket, the group layout and clip boxes.

use std::any::Any;

use deskshell_ui::StateLayer;
use deskshell_ui::anim::motion::SHORT;
use deskshell_ui::anim::{Easing, Lerp, Tween, clock};
use deskshell_ui::presence::Moving;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, Widget};
use iced::{
    Background, Border, Color, Element, Event, Length, Point, Rectangle, Size, Theme, mouse, window,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    fn from_mouse(button: mouse::Button) -> Option<Self> {
        match button {
            mouse::Button::Left => Some(Self::Left),
            mouse::Button::Middle => Some(Self::Middle),
            mouse::Button::Right => Some(Self::Right),
            _ => None,
        }
    }
}

/// 120 a notch, positive away from the user. iced_exwlshell already flips the Wayland sign.
/// Touchpad pixel deltas pass as they are.
pub fn angle(delta: mouse::ScrollDelta) -> f32 {
    match delta {
        mouse::ScrollDelta::Lines { y, .. } => y * 120.0,
        mouse::ScrollDelta::Pixels { y, .. } => y,
    }
}

pub const GROUP_MARGIN: f32 = 8.0;

type OnPress<'a, Message> = Box<dyn Fn(Button, Rectangle) -> Option<Message> + 'a>;

pub struct Spot<'a, Message> {
    content: Element<'a, Message>,
    on_press: Option<OnPress<'a, Message>>,
    on_scroll: Option<Box<dyn Fn(f32) -> Message + 'a>>,
    on_hover: Option<Box<dyn Fn(bool, Rectangle) -> Message + 'a>>,
    id: Option<Id>,
    base: Option<Color>,
    hover: Option<Color>,
    ease: Option<Ease>,
    radius: f32,
    inset: Option<Size>,
    shrink: f32,
    least: f32,
    over: bool,
    hit_margin: f32,
}

#[derive(Debug, Clone, Copy)]
struct Ease {
    still: bool,
}

#[derive(Debug)]
struct SpotState {
    hovered: bool,
    held: Option<mouse::Button>,
    layer: StateLayer,
    tints: Tween<Tints>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Tints {
    base: Color,
    hover: Color,
}

impl Lerp for Tints {
    fn lerp(self, to: Self, t: f32) -> Self {
        Self { base: blend(self.base, to.base, t), hover: blend(self.hover, to.hover, t) }
    }
}

// A clear colour has no hue of its own, so towards one only the alpha moves.
fn blend(from: Color, to: Color, t: f32) -> Color {
    if from.a == 0.0 {
        Color { a: from.a.lerp(to.a, t), ..to }
    } else if to.a == 0.0 {
        Color { a: from.a.lerp(to.a, t), ..from }
    } else {
        from.lerp(to, t)
    }
}

pub fn spot<'a, Message>(content: impl Into<Element<'a, Message>>) -> Spot<'a, Message> {
    Spot {
        content: content.into(),
        on_press: None,
        on_scroll: None,
        on_hover: None,
        id: None,
        base: None,
        hover: None,
        ease: None,
        radius: 0.0,
        inset: None,
        shrink: 0.0,
        least: 0.0,
        over: false,
        hit_margin: 0.0,
    }
}

impl<'a, Message> Spot<'a, Message> {
    pub fn on_press(
        mut self,
        on_press: impl Fn(Button, Rectangle) -> Option<Message> + 'a,
    ) -> Self {
        self.on_press = Some(Box::new(on_press));
        self
    }

    pub fn on_scroll(mut self, on_scroll: impl Fn(f32) -> Message + 'a) -> Self {
        self.on_scroll = Some(Box::new(on_scroll));
        self
    }

    pub fn on_hover(mut self, on_hover: impl Fn(bool, Rectangle) -> Message + 'a) -> Self {
        self.on_hover = Some(Box::new(on_hover));
        self
    }

    /// The name `Groups` finds it by.
    pub fn id(mut self, id: impl Into<Option<Id>>) -> Self {
        self.id = id.into();
        self
    }

    pub fn base(mut self, color: Color) -> Self {
        self.base = Some(color);
        self
    }

    pub fn hover(mut self, color: Color) -> Self {
        self.hover = Some(color);
        self
    }

    /// New colours come in over `SHORT`, or at once when `still`.
    pub fn ease(mut self, still: bool) -> Self {
        self.ease = Some(Ease { still });
        self
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    /// The plate ends `side` before each side of the content, or past it when negative.
    pub fn inset(mut self, side: f32, height: f32) -> Self {
        self.inset = Some(Size::new(side, height));
        self
    }

    pub fn shrink(mut self, margin: f32) -> Self {
        self.shrink = margin;
        self
    }

    /// The plate is at least this wide.
    pub fn least(mut self, width: f32) -> Self {
        self.least = width;
        self
    }

    /// The plate lies over the content, for a picture that would hide it.
    pub fn over(mut self) -> Self {
        self.over = true;
        self
    }

    pub fn hit_margin(mut self, margin: f32) -> Self {
        self.hit_margin = margin;
        self
    }

    fn hover_shows(&self) -> bool {
        self.hover
            .is_some_and(|hover| self.base != Some(hover))
    }

    fn tints(&self) -> Tints {
        let base = self.base.unwrap_or(Color::TRANSPARENT);
        Tints { base, hover: self.hover.unwrap_or(base) }
    }

    fn background(&self, state: &SpotState) -> Option<Color> {
        let tints = if self.ease.is_some() { state.tints.value() } else { self.tints() };
        let color = state
            .layer
            .tint(tints.base, tints.hover);
        (color.a > 0.0).then_some(color)
    }

    fn plate(&self, outer: Rectangle) -> Rectangle {
        let inner = match self.inset {
            Some(inset) => Rectangle {
                x: outer.x + inset.width,
                y: outer.center_y() - inset.height / 2.0,
                width: (outer.width - 2.0 * inset.width).max(0.0),
                height: inset.height,
            },
            None => outer.shrink(self.shrink),
        };
        if inner.width < self.least {
            Rectangle { x: inner.center_x() - self.least / 2.0, width: self.least, ..inner }
        } else {
            inner
        }
    }

    fn fill(&self, renderer: &mut iced::Renderer, bounds: Rectangle, color: Color) {
        renderer.fill_quad(
            Quad {
                bounds,
                border: Border { radius: self.radius.into(), ..Border::default() },
                ..Quad::default()
            },
            Background::Color(color),
        );
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Spot<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SpotState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SpotState {
            hovered: false,
            held: None,
            layer: StateLayer::default(),
            tints: Tween::new(self.tints(), SHORT, Easing::Linear),
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
        if let Some(ease) = &self.ease {
            let tints = &mut tree
                .state
                .downcast_mut::<SpotState>()
                .tints;
            if ease.still {
                tints.jump(self.tints());
            } else {
                tints.set(self.tints(), clock::now());
            }
        }
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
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
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.id.is_some() {
            operation.container(self.id.as_ref(), layout.bounds());
        }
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
        renderer: &iced::Renderer,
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
        let bounds = layout.bounds();
        let hovered = cursor.is_over(bounds.expand(self.hit_margin));
        let state = tree.state.downcast_mut::<SpotState>();
        if let Event::Window(window::Event::RedrawRequested(now)) = event
            && state.tints.settle(*now)
        {
            shell.request_redraw();
        }
        if state.hovered != hovered {
            state.hovered = hovered;
            if let Some(on_hover) = &self.on_hover {
                shell.publish(on_hover(hovered, bounds));
            }
        }
        let reaches = hovered && !shell.is_event_captured();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(button)) if reaches => {
                let message = Button::from_mouse(*button).and_then(|button| {
                    self.on_press
                        .as_ref()
                        .and_then(|on_press| on_press(button, bounds))
                });
                if let Some(message) = message {
                    shell.publish(message);
                    shell.capture_event();
                    state.held = Some(*button);
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(button)) => {
                state
                    .held
                    .take_if(|held| held == button);
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if reaches => {
                if let Some(on_scroll) = &self.on_scroll {
                    shell.publish(on_scroll(angle(*delta)));
                    shell.capture_event();
                }
            }
            _ => {}
        }
        if !hovered {
            state.held = None;
        }
        let pressed = state.held.is_some() && (self.hover.is_some() || self.base.is_some());
        if state.layer.update(
            event,
            hovered && self.hover_shows(),
            pressed,
            true,
        ) {
            shell.request_redraw();
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let inner = self
            .content
            .as_widget()
            .mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            );
        if inner == mouse::Interaction::None
            && self.on_press.is_some()
            && cursor.is_over(layout.bounds().expand(self.hit_margin))
        {
            mouse::Interaction::Pointer
        } else {
            inner
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let background = self
            .background(tree.state.downcast_ref::<SpotState>())
            .map(|color| (self.plate(layout.bounds()), color));
        if let Some((plate, color)) = background
            && !self.over
        {
            self.fill(renderer, plate, color);
        }
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        if let Some((plate, color)) = background
            && self.over
        {
            renderer.with_layer(plate, |renderer| {
                self.fill(renderer, plate, color);
            });
        }
    }
}

impl<'a, Message: 'a> From<Spot<'a, Message>> for Element<'a, Message> {
    fn from(spot: Spot<'a, Message>) -> Self {
        Element::new(spot)
    }
}

pub struct Bracket<'a, Message> {
    content: Element<'a, Message>,
    fill: Color,
    border: Color,
    radius: f32,
}

pub fn bracket<'a, Message>(
    content: impl Into<Element<'a, Message>>,
    fill: Color,
    border: Color,
    radius: f32,
) -> Bracket<'a, Message> {
    Bracket { content: content.into(), fill, border, radius }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Bracket<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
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
        renderer: &iced::Renderer,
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
        renderer: &iced::Renderer,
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
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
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
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        renderer.fill_quad(
            Quad {
                bounds: Rectangle { x: bounds.x - 1.0, width: bounds.width + 2.0, ..bounds },
                border: Border { color: self.border, width: 1.0, radius: self.radius.into() },
                ..Quad::default()
            },
            Background::Color(self.fill),
        );
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }
}

impl<'a, Message: 'a> From<Bracket<'a, Message>> for Element<'a, Message> {
    fn from(bracket: Bracket<'a, Message>) -> Self {
        Element::new(bracket)
    }
}

pub struct Groups<'a, Message> {
    left: Element<'a, Message>,
    right: Element<'a, Message>,
    center: Box<dyn Fn(f32) -> Element<'a, Message> + 'a>,
    built: Element<'a, Message>,
    built_for: Option<f32>,
    gap: f32,
    on_max_width: Option<Box<dyn Fn(f32) -> Message + 'a>>,
    watched: Vec<Watch<'a, Message>>,
    report_again: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Left,
    Center,
    Right,
}

/// A spot whose place is reported once it rests.
struct Watch<'a, Message> {
    id: Id,
    group: Group,
    edge: Edge,
    /// The place the owner has. Without one it has the last that was reported.
    known: Option<f32>,
    /// The owner moves it. What a `presence` moves shows by itself.
    moves: bool,
    report: Box<dyn Fn(f32) -> Message + Sync + 'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Left,
    Middle,
    Right,
}

impl Edge {
    fn place(self, bar: Rectangle, spot: Rectangle) -> f32 {
        match self {
            Self::Left => spot.x - bar.x,
            Self::Middle => spot.center_x() - bar.x,
            Self::Right => bar.x + bar.width - (spot.x + spot.width),
        }
    }
}

#[derive(Debug, Default)]
struct GroupsState {
    drawn: bool,
    max_width: f32,
    width: Report,
    spots: Vec<Option<Rectangle>>,
    places: Vec<Report>,
}

/// A measure of the layout, published on the first frame and then once it has kept still for
/// one. Every report is a message, and a message rebuilds every surface.
#[derive(Debug, Clone, Copy, Default)]
struct Report {
    seen: Option<f32>,
    sent: Option<f32>,
}

enum Next {
    Nothing,
    Look,
    Send,
}

impl Report {
    fn check(&mut self, value: f32, first: bool) -> Next {
        let rested = first || self.seen == Some(value);
        self.seen = Some(value);
        if self.sent == Some(value) {
            Next::Nothing
        } else if rested {
            self.sent = Some(value);
            Next::Send
        } else {
            Next::Look
        }
    }
}

/// Finds the watched spots, and whether an item still opens or closes. A spot that leaves is
/// not found.
struct Spots<'a, 'b, Message> {
    watched: &'a [Watch<'b, Message>],
    found: &'a mut [Option<Rectangle>],
    moving: bool,
}

impl<Message> Operation for Spots<'_, '_, Message> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if let Some(at) = self
            .watched
            .iter()
            .position(|watch| Some(&watch.id) == id)
        {
            self.found[at] = Some(bounds);
        }
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        self.moving |= state
            .downcast_ref::<Moving>()
            .is_some_and(Moving::found);
    }
}

pub fn groups<'a, Message: 'a>(
    left: impl Into<Element<'a, Message>>,
    center: impl Fn(f32) -> Element<'a, Message> + 'a,
    right: impl Into<Element<'a, Message>>,
) -> Groups<'a, Message> {
    Groups {
        left: left.into(),
        right: right.into(),
        center: Box::new(center),
        built: Element::new(iced::widget::Space::new()),
        built_for: None,
        gap: 48.0,
        on_max_width: None,
        watched: Vec::new(),
        report_again: false,
    }
}

pub fn center_width(width: f32, left: f32, right: f32, gap: f32) -> f32 {
    (width - 2.0 * left.max(right) - gap).max(0.0)
}

impl<'a, Message: 'a> Groups<'a, Message> {
    pub fn on_max_width(mut self, on_max_width: impl Fn(f32) -> Message + 'a) -> Self {
        self.on_max_width = Some(Box::new(on_max_width));
        self
    }

    /// Reports how far the spot named `id` in the right group ends from the right edge.
    pub fn on_inset(mut self, id: Id, report: impl Fn(f32) -> Message + Sync + 'a) -> Self {
        self.watched.push(Watch {
            id,
            group: Group::Right,
            edge: Edge::Right,
            known: None,
            moves: false,
            report: Box::new(report),
        });
        self
    }

    /// Reports where the spot named `id` in the left group starts, if that is not `known`.
    pub fn on_place(
        mut self,
        id: Id,
        known: Option<f32>,
        report: impl Fn(f32) -> Message + Sync + 'a,
    ) -> Self {
        if known.is_some() {
            self.watched.push(Watch {
                id,
                group: Group::Left,
                edge: Edge::Left,
                known,
                moves: false,
                report: Box::new(report),
            });
        }
        self
    }

    /// Reports where the middle of the spot named `id` is, if that is not `known`. While the
    /// owner says that it `moves`, nothing is reported.
    pub fn on_middle(
        mut self,
        id: Id,
        group: Group,
        known: f32,
        moves: bool,
        report: impl Fn(f32) -> Message + Sync + 'a,
    ) -> Self {
        self.watched.push(Watch {
            id,
            group,
            edge: Edge::Middle,
            known: Some(known),
            moves,
            report: Box::new(report),
        });
        self
    }

    pub fn report_again(mut self, again: bool) -> Self {
        self.report_again = again;
        self
    }

    fn report(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        shell: &mut Shell<'_, Message>,
    ) {
        let state = tree.state.downcast_ref::<GroupsState>();
        let width = self.report_again || state.width.sent != Some(state.max_width);
        let moving = self.find_spots(tree, layout, renderer, width);
        let state = tree.state.downcast_mut::<GroupsState>();
        let first = !std::mem::replace(&mut state.drawn, true);
        // `layout` is that of the last frame. Something on the bar moves on in this one.
        if moving || shell.is_layout_invalid() {
            shell.request_redraw();
            return;
        }
        let mut look = false;
        if let Some(on_max_width) = &self.on_max_width {
            match state
                .width
                .check(state.max_width, first)
            {
                Next::Nothing if !self.report_again => {}
                Next::Look => look = true,
                Next::Nothing | Next::Send => shell.publish(on_max_width(state.max_width)),
            }
        }
        for ((spot, report), watch) in state
            .spots
            .iter()
            .zip(&mut state.places)
            .zip(&self.watched)
        {
            let Some(spot) = spot else {
                continue;
            };
            let place = watch.edge.place(layout.bounds(), *spot);
            report.sent = watch.known.or(report.sent);
            if watch.moves {
                look |= report.sent != Some(place);
                report.seen = None;
                continue;
            }
            match report.check(place, first) {
                Next::Nothing => {}
                Next::Look => look = true,
                Next::Send => shell.publish((watch.report)(place)),
            }
        }
        if look {
            shell.request_redraw();
        }
    }

    // A press can open a popover under a spot that still moves, so its place goes out first.
    fn report_pressed(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        cursor: Point,
        renderer: &iced::Renderer,
        shell: &mut Shell<'_, Message>,
    ) {
        self.find_spots(tree, layout, renderer, false);
        let state = tree.state.downcast_mut::<GroupsState>();
        for ((spot, report), watch) in state
            .spots
            .iter()
            .zip(&mut state.places)
            .zip(&self.watched)
        {
            if watch.edge == Edge::Right
                && let Some(spot) = spot
                && (spot.x..spot.x + spot.width).contains(&cursor.x)
            {
                let place = watch.edge.place(layout.bounds(), *spot);
                if report.sent != Some(place) {
                    report.sent = Some(place);
                    shell.publish((watch.report)(place));
                }
            }
        }
    }

    // At rest a redraw walks only the right group. The left one matters while the width is due or
    // a menu hangs from it, the center while a tooltip does.
    fn find_spots(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        width: bool,
    ) -> bool {
        let state = tree.state.downcast_mut::<GroupsState>();
        state.spots.clear();
        state
            .spots
            .resize(self.watched.len(), None);
        state
            .places
            .resize(self.watched.len(), Report::default());
        let mut spots = Spots { watched: &self.watched, found: &mut state.spots, moving: false };
        let [left, center] = [Group::Left, Group::Center].map(|group| {
            self.watched
                .iter()
                .any(|watch| watch.group == group)
        });
        for (((group, walk), tree), layout) in
            [(&mut self.left, width || left), (&mut self.built, center), (&mut self.right, true)]
                .into_iter()
                .zip(&mut tree.children)
                .zip(layout.children())
        {
            if walk {
                group
                    .as_widget_mut()
                    .operate(tree, layout, renderer, &mut spots);
            }
        }
        spots.moving
    }

    fn parts(&self) -> [&Element<'a, Message>; 3] {
        [&self.left, &self.built, &self.right]
    }

    fn parts_mut(&mut self) -> [&mut Element<'a, Message>; 3] {
        [&mut self.left, &mut self.built, &mut self.right]
    }
}

impl<'a, Message: 'a> Widget<Message, Theme, iced::Renderer> for Groups<'a, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<GroupsState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(GroupsState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.parts()
            .into_iter()
            .map(Tree::new)
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        if tree.children.len() != 3 {
            tree.children = self.children();
            return;
        }
        tree.children[0].diff(self.left.as_widget());
        tree.children[2].diff(self.right.as_widget());
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits
            .width(Length::Fill)
            .height(Length::Fill)
            .max();
        let loose = layout::Limits::new(Size::ZERO, size);
        let [left_tree, center_tree, right_tree] = &mut tree.children[..] else {
            return layout::Node::new(size);
        };
        let left = self
            .left
            .as_widget_mut()
            .layout(left_tree, renderer, &loose);
        let right = self
            .right
            .as_widget_mut()
            .layout(right_tree, renderer, &loose);
        let max_width = center_width(
            size.width,
            left.size().width,
            right.size().width,
            self.gap,
        );
        let state = tree.state.downcast_mut::<GroupsState>();
        state.max_width = max_width;
        // While the groups move, the center keeps the width the shell sized its chips for.
        let max_width = state.width.sent.unwrap_or(max_width);
        if self.built_for != Some(max_width) {
            self.built_for = Some(max_width);
            self.built = (self.center)(max_width);
            center_tree.diff(self.built.as_widget());
        }
        let center = self
            .built
            .as_widget_mut()
            .layout(center_tree, renderer, &loose);
        let middle = |node: &layout::Node| (size.height - node.size().height) / 2.0;
        let left_at = Point::new(GROUP_MARGIN, middle(&left));
        let right_at = Point::new(
            size.width - GROUP_MARGIN - right.size().width,
            middle(&right),
        );
        let center_at = Point::new(
            (size.width - center.size().width) / 2.0,
            middle(&center),
        );
        layout::Node::with_children(
            size,
            vec![left.move_to(left_at), center.move_to(center_at), right.move_to(right_at)],
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        for ((child, state), layout) in self
            .parts_mut()
            .into_iter()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child
                .as_widget_mut()
                .operate(state, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Mouse(mouse::Event::ButtonPressed(_)) = event
            && let Some(cursor) = cursor.position_in(layout.bounds())
        {
            self.report_pressed(tree, layout, cursor, renderer, shell);
        }
        for ((child, state), layout) in self
            .parts_mut()
            .into_iter()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                state, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
        if matches!(
            event,
            Event::Window(window::Event::RedrawRequested(_))
        ) {
            self.report(tree, layout, renderer, shell);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.parts()
            .into_iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, state), layout)| {
                child
                    .as_widget()
                    .mouse_interaction(state, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let parts = self.parts();
        for at in [0, 2, 1] {
            if let (Some(state), Some(layout)) = (tree.children.get(at), layout.children().nth(at))
            {
                parts[at].as_widget().draw(
                    state, renderer, theme, style, layout, cursor, viewport,
                );
            }
        }
    }
}

impl<'a, Message: 'a> From<Groups<'a, Message>> for Element<'a, Message> {
    fn from(groups: Groups<'a, Message>) -> Self {
        Element::new(groups)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Center { pad: f32 },
    Start { left: f32, right: f32 },
}

impl Place {
    fn natural(self, width: f32) -> f32 {
        match self {
            Self::Center { pad } => width + 2.0 * pad,
            Self::Start { left, right } => left + width + right,
        }
    }

    fn x(self, width: f32, child: f32) -> f32 {
        match self {
            Self::Center { .. } => (width - child) / 2.0,
            Self::Start { left, .. } => left,
        }
    }
}

/// A `container` would squeeze a `row` past its bounds, so children keep their natural size.
/// The pointer reaches them only inside the box.
pub struct Clip<'a, Message> {
    width: Option<f32>,
    height: f32,
    children: Vec<Element<'a, Message>>,
    places: Vec<Place>,
}

pub fn clip<'a, Message>(width: Option<f32>, height: f32) -> Clip<'a, Message> {
    Clip { width, height, children: Vec::with_capacity(2), places: Vec::with_capacity(2) }
}

impl<'a, Message> Clip<'a, Message> {
    pub fn push(mut self, child: impl Into<Element<'a, Message>>, place: Place) -> Self {
        self.children.push(child.into());
        self.places.push(place);
        self
    }
}

fn inside(cursor: mouse::Cursor, bounds: Rectangle) -> mouse::Cursor {
    if cursor.is_over(bounds) { cursor } else { mouse::Cursor::Unavailable }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Clip<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        self.children
            .iter()
            .map(Tree::new)
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Fixed(self.height))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        let loose = layout::Limits::new(Size::ZERO, Size::new(f32::INFINITY, self.height));
        let mut width = self.width.unwrap_or(0.0);
        let mut children = Vec::with_capacity(self.children.len());
        for ((child, state), place) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(&self.places)
        {
            let node = child
                .as_widget_mut()
                .layout(state, renderer, &loose);
            if self.width.is_none() {
                width = width.max(place.natural(node.size().width));
            }
            children.push(node);
        }
        for (node, place) in children.iter_mut().zip(&self.places) {
            let size = node.size();
            node.move_to_mut(Point::new(
                place.x(width, size.width),
                (self.height - size.height) / 2.0,
            ));
        }
        layout::Node::with_children(Size::new(width, self.height), children)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        for ((child, state), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child
                .as_widget_mut()
                .operate(state, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let cursor = inside(cursor, layout.bounds());
        for ((child, state), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                state, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let cursor = inside(cursor, layout.bounds());
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, state), layout)| {
                child
                    .as_widget()
                    .mouse_interaction(state, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(visible) = bounds.intersection(viewport) else {
            return;
        };
        let cursor = inside(cursor, bounds);
        renderer.with_layer(visible, |renderer| {
            for ((child, state), layout) in self
                .children
                .iter()
                .zip(&tree.children)
                .zip(layout.children())
            {
                child.as_widget().draw(
                    state, renderer, theme, style, layout, cursor, &visible,
                );
            }
        });
    }
}

impl<'a, Message: 'a> From<Clip<'a, Message>> for Element<'a, Message> {
    fn from(clip: Clip<'a, Message>) -> Self {
        Element::new(clip)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Instant;

    use deskshell_ui::anim::motion::QUICK;
    use iced::advanced::clipboard;
    use iced::advanced::renderer::Headless;
    use iced::widget::Space;
    use iced::window::RedrawRequest;
    use iced_test::runtime::user_interface::{self, UserInterface};

    use super::*;

    const BASE: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.05 };
    const TINT: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.1 };
    const INSIDE: Point = Point::new(20.0, 10.0);
    const OUTSIDE: Point = Point::new(20.0, 50.0);

    #[derive(Debug, Clone, PartialEq)]
    enum Msg {
        Pressed(Button),
        Hover(bool),
    }

    struct Rig {
        renderer: iced::Renderer,
        tree: Tree,
    }

    fn plain<'a>() -> Spot<'a, Msg> {
        spot(Space::new().width(40).height(20)).on_press(|button, _| match button {
            Button::Left | Button::Right => Some(Msg::Pressed(button)),
            Button::Middle => None,
        })
    }

    fn tinted<'a>() -> Spot<'a, Msg> {
        plain().base(BASE).hover(TINT)
    }

    impl Rig {
        fn new() -> Self {
            let renderer = iced::futures::executor::block_on(iced::Renderer::new(
                iced::Font::DEFAULT,
                iced::Pixels(14.0),
                Some("tiny-skia"),
            ))
            .expect("a headless renderer");
            Self { renderer, tree: Tree::new(&tinted() as &dyn Widget<_, _, _>) }
        }

        fn send(
            &mut self,
            mut spot: Spot<'_, Msg>,
            event: &Event,
            at: Point,
        ) -> (RedrawRequest, Vec<Msg>) {
            let viewport = Rectangle::new(Point::ORIGIN, Size::new(100.0, 100.0));
            let limits = layout::Limits::new(Size::ZERO, viewport.size());
            let node = spot.layout(&mut self.tree, &self.renderer, &limits);
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            spot.update(
                &mut self.tree,
                event,
                Layout::new(&node),
                mouse::Cursor::Available(at),
                &self.renderer,
                &mut clipboard::Null,
                &mut shell,
                &viewport,
            );
            (shell.redraw_request(), messages)
        }

        fn frame(&mut self, now: Instant, at: Point) -> (RedrawRequest, f32) {
            let event = Event::Window(window::Event::RedrawRequested(now));
            let (redraw, _) = self.send(tinted(), &event, at);
            let state = self
                .tree
                .state
                .downcast_ref::<SpotState>();
            let color = tinted()
                .background(state)
                .expect("a base");
            (redraw, color.a)
        }
    }

    fn moved(position: Point) -> Event {
        Event::Mouse(mouse::Event::CursorMoved { position })
    }

    fn press(button: mouse::Button) -> Event {
        Event::Mouse(mouse::Event::ButtonPressed(button))
    }

    fn release(button: mouse::Button) -> Event {
        Event::Mouse(mouse::Event::ButtonReleased(button))
    }

    #[test]
    fn a_spot_tints_at_once_and_fades_when_the_pointer_leaves() {
        let mut rig = Rig::new();
        let (redraw, _) = rig.send(tinted(), &moved(INSIDE), INSIDE);
        assert_eq!(redraw, RedrawRequest::NextFrame);
        assert_eq!(
            rig.frame(Instant::now(), INSIDE),
            (RedrawRequest::Wait, TINT.a)
        );
        let before = Instant::now();
        let (redraw, _) = rig.send(tinted(), &moved(OUTSIDE), OUTSIDE);
        let after = Instant::now();
        assert_eq!(redraw, RedrawRequest::NextFrame);
        let (redraw, first) = rig.frame(before, OUTSIDE);
        assert_eq!(
            (redraw, first),
            (RedrawRequest::NextFrame, TINT.a)
        );
        let (redraw, half) = rig.frame(after + QUICK / 2, OUTSIDE);
        assert_eq!(redraw, RedrawRequest::NextFrame);
        assert!(half > BASE.a && half < TINT.a, "{half}");
        assert_eq!(
            rig.frame(after + QUICK, OUTSIDE),
            (RedrawRequest::Wait, BASE.a)
        );
    }

    #[test]
    fn a_spot_fires_on_the_press_and_shows_it_until_the_release() {
        let mut rig = Rig::new();
        rig.send(tinted(), &moved(INSIDE), INSIDE);
        for (mouse, button) in
            [(mouse::Button::Left, Button::Left), (mouse::Button::Right, Button::Right)]
        {
            let (redraw, messages) = rig.send(tinted(), &press(mouse), INSIDE);
            assert_eq!(
                (redraw, messages),
                (
                    RedrawRequest::NextFrame,
                    vec![Msg::Pressed(button)]
                )
            );
            let (redraw, held) = rig.frame(Instant::now(), INSIDE);
            assert_eq!(redraw, RedrawRequest::Wait, "a held press rests");
            assert!(held > TINT.a + 0.05, "{held}");
            let (redraw, messages) = rig.send(tinted(), &release(mouse), INSIDE);
            assert_eq!(
                (redraw, messages),
                (RedrawRequest::NextFrame, Vec::new())
            );
            assert_eq!(
                rig.frame(Instant::now() + QUICK, INSIDE),
                (RedrawRequest::Wait, TINT.a)
            );
        }
    }

    #[test]
    fn a_press_ends_when_the_pointer_leaves() {
        let mut rig = Rig::new();
        rig.send(tinted(), &moved(INSIDE), INSIDE);
        rig.send(tinted(), &press(mouse::Button::Left), INSIDE);
        rig.send(tinted(), &moved(OUTSIDE), OUTSIDE);
        assert_eq!(
            rig.frame(Instant::now() + QUICK, OUTSIDE),
            (RedrawRequest::Wait, BASE.a)
        );
        rig.send(tinted(), &moved(INSIDE), INSIDE);
        assert_eq!(rig.frame(Instant::now(), INSIDE).1, TINT.a);
    }

    #[test]
    fn a_button_the_spot_ignores_shows_no_press() {
        let mut rig = Rig::new();
        rig.send(tinted(), &moved(INSIDE), INSIDE);
        rig.frame(Instant::now(), INSIDE);
        let (redraw, messages) = rig.send(tinted(), &press(mouse::Button::Middle), INSIDE);
        assert_eq!(
            (redraw, messages),
            (RedrawRequest::Wait, Vec::new())
        );
        assert_eq!(rig.frame(Instant::now(), INSIDE).1, TINT.a);
    }

    #[test]
    fn a_spot_with_no_colors_asks_for_no_frame() {
        let mut rig = Rig::new();
        let bare = || plain().on_hover(|entered, _| Msg::Hover(entered));
        let frame = Event::Window(window::Event::RedrawRequested(Instant::now()));
        let steps = [
            (frame.clone(), OUTSIDE, vec![]),
            (moved(INSIDE), INSIDE, vec![Msg::Hover(true)]),
            (
                press(mouse::Button::Left),
                INSIDE,
                vec![Msg::Pressed(Button::Left)],
            ),
            (release(mouse::Button::Left), INSIDE, vec![]),
            (frame, INSIDE, vec![]),
            (moved(OUTSIDE), OUTSIDE, vec![Msg::Hover(false)]),
        ];
        for (event, at, expected) in steps {
            assert_eq!(
                rig.send(bare(), &event, at),
                (RedrawRequest::Wait, expected),
                "{event:?}"
            );
        }
    }

    #[test]
    fn the_center_gets_what_the_wider_group_leaves() {
        assert_eq!(center_width(1260.0, 300.0, 340.0, 48.0), 532.0);
        assert_eq!(center_width(400.0, 300.0, 340.0, 48.0), 0.0);
    }

    /// Counts the walks over its group.
    struct Walked<'a>(f32, &'a Cell<usize>);

    impl<Message> Widget<Message, Theme, iced::Renderer> for Walked<'_> {
        fn size(&self) -> Size<Length> {
            Size::new(Length::Fixed(self.0), Length::Fixed(20.0))
        }

        fn layout(
            &mut self,
            _tree: &mut Tree,
            _renderer: &iced::Renderer,
            _limits: &layout::Limits,
        ) -> layout::Node {
            layout::Node::new(Size::new(self.0, 20.0))
        }

        fn operate(
            &mut self,
            _tree: &mut Tree,
            _layout: Layout<'_>,
            _renderer: &iced::Renderer,
            _operation: &mut dyn Operation,
        ) {
            self.1.set(self.1.get() + 1);
        }

        fn draw(
            &self,
            _tree: &Tree,
            _renderer: &mut iced::Renderer,
            _theme: &Theme,
            _style: &renderer::Style,
            _layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _viewport: &Rectangle,
        ) {
        }
    }

    #[test]
    fn a_bar_at_rest_walks_the_left_group_only_for_a_menu() {
        let mut renderer = Rig::new().renderer;
        let walks = [(); 2].map(|()| Cell::new(0));
        let mut cache = user_interface::Cache::new();
        let now = Instant::now();
        let mut frame = |left: f32, menu: Option<f32>| {
            let view = groups(
                Element::new(Walked(left, &walks[0])),
                |_| Space::new().into(),
                Element::new(Walked(50.0, &walks[1])),
            )
            .on_max_width(|width| width)
            .on_place(Id::new("menu"), menu, |x| x);
            let mut ui = UserInterface::build(
                view,
                Size::new(800.0, 48.0),
                std::mem::replace(&mut cache, user_interface::Cache::new()),
                &mut renderer,
            );
            let mut messages = Vec::new();
            let _ = ui.update(
                &[Event::Window(window::Event::RedrawRequested(now))],
                mouse::Cursor::Unavailable,
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            cache = ui.into_cache();
            (walks.each_ref().map(Cell::take), messages)
        };
        assert_eq!(frame(100.0, None), ([1, 1], vec![552.0]));
        assert_eq!(frame(100.0, None), ([0, 1], vec![]));
        assert_eq!(frame(120.0, None), ([1, 1], vec![]));
        assert_eq!(frame(120.0, None), ([1, 1], vec![512.0]));
        assert_eq!(frame(120.0, None), ([0, 1], vec![]));
        assert_eq!(frame(120.0, Some(30.0)), ([1, 1], vec![]));
    }

    #[test]
    fn wheel_angles() {
        assert_eq!(
            angle(mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 }),
            -120.0
        );
        assert_eq!(
            angle(mouse::ScrollDelta::Pixels { x: 3.0, y: 7.5 }),
            7.5
        );
    }
}
