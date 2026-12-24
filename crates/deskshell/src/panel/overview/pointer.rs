//! Pointer handling for the overview: hover, click, drag and drop, the wheel.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::{Element, Event, Length, Point, Rectangle, Size, Theme, Vector, mouse, window};

use super::cards::CardAt;
use super::{Message, Overview};
use crate::panel;

const DRAG_THRESHOLD: f32 = 10.0;

pub struct Pointer<'a> {
    overview: &'a Overview,
    content: Element<'a, panel::Message>,
}

#[derive(Debug, Default)]
struct State {
    press: Option<Press>,
    dragging: bool,
    hover: Option<u64>,
    reported: Option<Size>,
}

#[derive(Debug, Clone, Copy)]
struct Press {
    address: u64,
    origin: Point,
    /// The same place on the surface, which stays put while the cards rise.
    on_surface: Point,
    /// The card as it was drawn, on the surface. It can glide away under a still pointer.
    card: Rectangle,
    scrolled: bool,
}

impl<'a> Pointer<'a> {
    pub fn new(overview: &'a Overview, content: impl Into<Element<'a, panel::Message>>) -> Self {
        Self { overview, content: content.into() }
    }

    /// The card drawn there. Only the cards know where they are while they glide.
    fn card_at(
        &mut self,
        trees: &mut [Tree],
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        point: Point,
    ) -> Option<(u64, Rectangle)> {
        let mut find = CardAt::new(point);
        self.content.as_widget_mut().operate(
            &mut trees[0],
            layout.children().next()?,
            renderer,
            &mut find,
        );
        find.card
    }
}

fn hover(state: &mut State, card: Option<u64>, shell: &mut Shell<'_, panel::Message>) {
    if card != state.hover {
        state.hover = card;
        publish(shell, Message::Hover(card));
    }
}

fn publish(shell: &mut Shell<'_, panel::Message>, message: Message) {
    shell.publish(panel::Message::Overview(message));
}

impl Widget<panel::Message, Theme, iced::Renderer> for Pointer<'_> {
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
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(Length::Fill, Length::Fill, Size::ZERO);
        let child = self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        layout::Node::with_children(size, vec![child])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = layout.children().next() {
            self.content
                .as_widget_mut()
                .operate(&mut tree.children[0], child, renderer, operation);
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
        shell: &mut Shell<'_, panel::Message>,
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
        let Tree { state, children: trees, .. } = tree;
        let state = state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let size = bounds.size();
        if self.overview.size() != Some((size.width, size.height)) {
            // The geometry is for another size until the panel hears this one.
            if state.reported != Some(size) {
                state.reported = Some(size);
                publish(shell, Message::Resized(size.width, size.height));
            }
            return;
        }
        let position = cursor.position_in(bounds);
        let offset = Vector::new(bounds.x, bounds.y);
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let Some(point) = position else {
                    return;
                };
                if let Some(press) = state.press {
                    let way = point + offset - press.on_surface;
                    let moved = way.x.abs() > DRAG_THRESHOLD || way.y.abs() > DRAG_THRESHOLD;
                    if state.dragging {
                        publish(shell, Message::DragMove(point.x, point.y));
                    } else if moved {
                        state.dragging = true;
                        // The panel drops its hover with this message too.
                        state.hover = None;
                        publish(
                            shell,
                            Message::DragStart {
                                address: press.address,
                                grab: (
                                    press.on_surface.x - press.card.x,
                                    press.on_surface.y - press.card.y,
                                ),
                                size: (press.card.width, press.card.height),
                                pointer: (point.x, point.y),
                            },
                        );
                    }
                    return;
                }
                let card = self.card_at(trees, layout, renderer, point);
                hover(state, card.map(|(address, _)| address), shell);
            }
            Event::Window(window::Event::RedrawRequested(_)) => {
                // Retest the hover each frame, so a card that scrolls or glides under a still
                // pointer takes it, unless a press holds the grab.
                if state.press.is_none()
                    && let Some(point) = position
                {
                    let card = self.card_at(trees, layout, renderer, point);
                    hover(state, card.map(|(address, _)| address), shell);
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if !state.dragging && state.hover.take().is_some() {
                    publish(shell, Message::Hover(None));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(point) = position else {
                    return;
                };
                shell.capture_event();
                let card = self.card_at(trees, layout, renderer, point);
                if card.is_none()
                    && self
                        .overview
                        .hit(point.x, point.y)
                        .backdrop
                {
                    shell.publish(panel::Message::Backdrop);
                    return;
                }
                state.dragging = false;
                state.press = card.map(|(address, card)| Press {
                    address,
                    origin: point,
                    on_surface: point + offset,
                    card: card + offset,
                    scrolled: false,
                });
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let Some(press) = state.press.take() else {
                    return;
                };
                shell.capture_event();
                let point = position.unwrap_or(press.origin);
                if std::mem::take(&mut state.dragging) {
                    publish(shell, Message::Drop(point.x, point.y));
                } else if (!press.scrolled && press.card.contains(point + offset))
                    || self
                        .card_at(trees, layout, renderer, point)
                        .is_some_and(|(address, _)| address == press.address)
                {
                    publish(shell, Message::Click(press.address));
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let Some(point) = position else {
                    return;
                };
                let (mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. }) =
                    *delta;
                if y != 0.0 {
                    if let Some(press) = &mut state.press {
                        press.scrolled = true;
                    }
                    shell.capture_event();
                    publish(
                        shell,
                        Message::Wheel { x: point.x, y: point.y, delta: *delta },
                    );
                }
            }
            _ => {}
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
        if let Some(child) = layout.children().next() {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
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
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if state.dragging {
            return mouse::Interaction::Grabbing;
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
}

impl<'a> From<Pointer<'a>> for Element<'a, panel::Message> {
    fn from(pointer: Pointer<'a>) -> Self {
        Element::new(pointer)
    }
}
