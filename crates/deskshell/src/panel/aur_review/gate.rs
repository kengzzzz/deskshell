//! The keys of the review, and what makes a press on Approve count.
//!
//! A press names what was drawn when it began. A key counts once until its release, a button lets
//! go when the drawn package changes, and what is drawn may be decided on after [`READING`].

use std::time::{Duration, Instant};

use deskshell_ui::anim::clock;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay, renderer};
use iced::keyboard::key::{Named, Physical};
use iced::keyboard::{self, Key, Modifiers};
use iced::{Element, Event, Length, Rectangle, Size, Vector, mouse, window};

use super::Message;
use crate::auth::shown::LET_GO;

pub const READING: Duration = Duration::from_secs(1);

pub struct Gate<'a> {
    content: Element<'a, Message>,
    token: Option<u64>,
    waits: bool,
    act: Option<Message>,
    skip: Option<Message>,
    enter: Option<Message>,
    off: bool,
}

impl<'a> Gate<'a> {
    /// `token` changes with the package, its files and what a press would do. None while the run is
    /// on the screen, so no change of the package behind it takes a press on Stop or Cancel.
    pub fn new(content: impl Into<Element<'a, Message>>, token: Option<u64>) -> Self {
        Self {
            content: content.into(),
            token,
            waits: false,
            act: None,
            skip: None,
            enter: None,
            off: false,
        }
    }

    /// Publishes [`Message::Due`] when `token` was on the screen for [`READING`].
    pub fn waits(mut self, waits: bool) -> Self {
        self.waits = waits;
        self
    }

    pub fn act(mut self, act: Option<Message>) -> Self {
        self.act = act;
        self
    }

    pub fn skip(mut self, skip: Option<Message>) -> Self {
        self.skip = skip;
        self
    }

    pub fn enter(mut self, enter: Option<Message>) -> Self {
        self.enter = enter;
        self
    }

    /// Every key is for the content. After it nothing counts that was still typed for it, which is
    /// a key that stays down, or one without a pause of [`READING`] before it.
    pub fn off(mut self, off: bool) -> Self {
        self.off = off;
        self
    }

    fn press(
        &self,
        key: &Key,
        physical: Physical,
        modifiers: Modifiers,
        fresh: bool,
    ) -> Option<Message> {
        if self.off {
            return None;
        }
        match key {
            Key::Named(Named::ArrowDown) => return Some(Message::Move(1)),
            Key::Named(Named::ArrowUp) => return Some(Message::Move(-1)),
            Key::Named(Named::PageDown | Named::Space) => return Some(Message::Page(1)),
            Key::Named(Named::PageUp) => return Some(Message::Page(-1)),
            _ => {}
        }
        if !fresh || modifiers.control() || modifiers.alt() || modifiers.logo() {
            return None;
        }
        if matches!(key, Key::Named(Named::Enter)) {
            return self.enter.clone();
        }
        match key
            .to_latin(physical)?
            .to_ascii_lowercase()
        {
            'a' => self.act.clone(),
            's' => self.skip.clone(),
            ' ' => Some(Message::Page(1)),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    token: Option<Option<u64>>,
    since: Option<Instant>,
    told: bool,
    /// iced_exwlshell sends the repeats of a held key as plain presses.
    held: Vec<Physical>,
    off: bool,
    /// The last key for a content that has gone, or the moment in which it went.
    typed: Option<Instant>,
}

impl Widget<Message, iced::Theme, iced::Renderer> for Gate<'_> {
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
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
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
        let state = tree.state.downcast_mut::<State>();
        if std::mem::replace(&mut state.off, self.off) && !self.off {
            state.typed = Some(clock::now());
        }
        if state.token != Some(self.token) {
            let replaced = state
                .token
                .replace(self.token)
                .is_some();
            state.since = None;
            state.told = false;
            if replaced {
                self.content.as_widget_mut().update(
                    &mut tree.children[0],
                    &LET_GO,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
            }
        }
        // The content goes first, so a key already counts from what the last frame showed.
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
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Window(window::Event::RedrawRequested(now)) if self.waits && !state.told => {
                let due = *state.since.get_or_insert(*now) + READING;
                if *now >= due {
                    state.told = true;
                    if let Some(token) = self.token {
                        shell.publish(Message::Due(token));
                    }
                } else {
                    shell.request_redraw_at(due);
                }
            }
            Event::Window(window::Event::Unfocused) => state.held.clear(),
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                physical_key,
                modifiers,
                repeat,
                ..
            }) => {
                let fresh = !repeat && !state.held.contains(physical_key);
                if fresh {
                    state.held.push(*physical_key);
                }
                let now = clock::now();
                let typing = state
                    .typed
                    .is_some_and(|typed| now < typed + READING);
                if let Some(message) = self.press(key, *physical_key, *modifiers, fresh && !typing)
                {
                    shell.publish(message);
                    shell.capture_event();
                } else if fresh && state.typed.is_some() {
                    state.typed = Some(now);
                }
            }
            Event::Keyboard(keyboard::Event::KeyReleased { physical_key, .. }) => {
                state
                    .held
                    .retain(|held| held != physical_key);
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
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

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a> From<Gate<'a>> for Element<'a, Message> {
    fn from(gate: Gate<'a>) -> Self {
        Element::new(gate)
    }
}
