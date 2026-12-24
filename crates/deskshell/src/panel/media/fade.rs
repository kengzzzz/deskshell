//! When a change of the shown track fades, for the widgets that show it.

use std::mem;
use std::time::Instant;

use deskshell_ui::anim::{clock, motion};

/// What another player in the same place does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Other {
    Fades,
    Cuts,
}

#[derive(Debug, Clone, Copy)]
pub struct Seen {
    /// The motion settings changed, which ends what runs.
    pub ended: bool,
    pub other: bool,
    pub plays: bool,
}

#[derive(Debug)]
pub struct Gate {
    opened: Instant,
    motion: motion::State,
    player: String,
}

impl Gate {
    pub fn new(player: &str) -> Self {
        Self { opened: clock::now(), motion: motion::current(), player: player.to_owned() }
    }

    /// The popover still arrives for `ENTER`. What comes in then belongs to its first picture.
    pub fn look(&mut self, player: &str, on_other: Other, now: Instant) -> Seen {
        let ended = mem::replace(&mut self.motion, motion::current()) != self.motion;
        let other = self.player != player;
        if other {
            player.clone_into(&mut self.player);
        }
        let arrived = now.saturating_duration_since(self.opened) >= motion::ENTER;
        let cut = other && on_other == Other::Cuts;
        Seen { ended, other, plays: arrived && !cut && !motion::off() }
    }
}
