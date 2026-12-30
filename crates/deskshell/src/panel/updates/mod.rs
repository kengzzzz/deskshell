//! The updates popover: the install step, progress, step chips, and Log, Stop and Hide.

pub mod progress;
mod view;

use std::sync::LazyLock;

use iced::Size;

use super::{Effect, Env};
use crate::panels::Panel;
use crate::updates::{self, Request, View};

pub const CONTENT: Size = Size::new(540.0, 166.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Log,
    Review,
    Stop,
    Hide,
    Redraw,
}

static IDLE: LazyLock<View> = LazyLock::new(View::default);

pub fn view_of<'a>(env: &Env<'a>) -> &'a View {
    match env.updates {
        Some(view) => view,
        None => &IDLE,
    }
}

#[derive(Debug, Default)]
pub struct Updates;

impl Updates {
    pub fn update(&mut self, message: Message, env: &Env<'_>, effects: &mut Vec<Effect>) {
        match message {
            Message::Log => {
                let argv = updates::log_argv(&view_of(env).log());
                effects.push(Effect::Spawn { argv, cwd: None });
            }
            Message::Review => effects.push(Effect::Show(Panel::AurReview)),
            Message::Stop => {
                if view_of(env).can_stop {
                    effects.push(Effect::Updates(Request::Cancel));
                }
            }
            Message::Hide => effects.push(Effect::Close),
            Message::Redraw => {}
        }
    }

    pub fn view<'a>(&'a self, env: &Env<'a>) -> iced::Element<'a, Message> {
        let review = env
            .aur
            .is_some_and(|aur| !aur.desk.is_empty());
        view::view(env.theme, view_of(env), review)
    }
}
