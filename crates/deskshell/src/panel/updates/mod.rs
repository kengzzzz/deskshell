//! The progress of a run, as the panel of the updates shows it, with Log and Stop.

pub mod progress;
mod view;

use std::sync::LazyLock;

pub use self::view::{gap, run};
use super::{Effect, Env};
use crate::updates::{self, Request, View};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Log,
    Stop,
}

static IDLE: LazyLock<View> = LazyLock::new(View::default);

pub fn view_of<'a>(env: &Env<'a>) -> &'a View {
    match env.updates {
        Some(view) => view,
        None => &IDLE,
    }
}

pub fn update(message: Message, env: &Env<'_>, effects: &mut Vec<Effect>) {
    let run = view_of(env);
    match message {
        // The terminal would open behind the panel.
        Message::Log => {
            effects.push(Effect::Close);
            effects.push(Effect::Spawn { argv: updates::log_argv(&run.log()), cwd: None });
        }
        Message::Stop => {
            if run.can_stop {
                effects.push(Effect::Updates(Request::Cancel));
            }
        }
    }
}
