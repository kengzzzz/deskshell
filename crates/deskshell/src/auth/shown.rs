//! Tells the owner which request a surface has drawn, so keys and presses act only on what was on
//! screen, and keeps the keyboard on a field.

use std::time::Instant;

use deskshell_ui::anim::clock;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::operation::{self, Outcome, focusable};
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay, renderer};
use iced::{
    Element, Event, Length, Point, Rectangle, Size, Vector, keyboard, mouse, touch, window,
};

pub struct Shown<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    token: u64,
    presses_from: Option<Instant>,
    on_shown: Message,
}

// A new request can replace the one on a sheet without the surface closing. A second Esc meant
// for the old request must not cancel one that was never on screen. A button acts on its release,
// so the owner says from when a press may begin.
pub fn shown<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    token: u64,
    presses_from: Option<Instant>,
    on_shown: Message,
) -> Shown<'a, Message, Theme, Renderer> {
    Shown { content: content.into(), token, presses_from, on_shown }
}

impl<Message, Theme, Renderer> Shown<'_, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer,
{
    fn focused(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer) -> Option<Id> {
        let mut find = focusable::find_focused();
        self.content.as_widget_mut().operate(
            tree,
            layout,
            renderer,
            &mut operation::black_box(&mut find),
        );
        match find.finish() {
            Outcome::Some(id) => Some(id),
            _ => None,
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

// A text input gives up the focus on a press outside it and on Esc.
fn may_unfocus(event: &Event) -> bool {
    is_press(event)
        || matches!(
            event,
            Event::Keyboard(keyboard::Event::KeyPressed { .. })
        )
}

// Every button lets go of its press on this one, also of a mouse press.
const LET_GO: Event =
    Event::Touch(touch::Event::FingerLost { id: touch::Finger(0), position: Point::ORIGIN });

#[derive(Debug, Default)]
struct Reported(Option<u64>);

impl<Message: Clone, Theme, Renderer> Widget<Message, Theme, Renderer>
    for Shown<'_, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Reported>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Reported::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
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
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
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
        if is_press(event)
            && self
                .presses_from
                .is_none_or(|from| clock::now() < from)
        {
            return;
        }
        let mut replaced = false;
        if let Event::Window(window::Event::RedrawRequested(_)) = event {
            let reported = tree.state.downcast_mut::<Reported>();
            if reported.0 != Some(self.token) {
                replaced = reported.0.is_some();
                reported.0 = Some(self.token);
                shell.publish(self.on_shown.clone());
            }
        }
        let tree = &mut tree.children[0];
        if replaced {
            self.content.as_widget_mut().update(
                tree, &LET_GO, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
        let focused = if may_unfocus(event) { self.focused(tree, layout, renderer) } else { None };
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
        if let Some(field) = focused
            && self
                .focused(tree, layout, renderer)
                .is_none()
        {
            self.content.as_widget_mut().operate(
                tree,
                layout,
                renderer,
                &mut focusable::focus::<()>(field),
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

impl<'a, Message: Clone + 'a, Theme: 'a, Renderer> From<Shown<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer + 'a,
{
    fn from(shown: Shown<'a, Message, Theme, Renderer>) -> Self {
        Element::new(shown)
    }
}
