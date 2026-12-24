//! Where a toast's card stands at an instant, from the instants its arrival or exit started.

use std::time::{Duration, Instant};

use deskshell_ui::anim::{Easing, motion, progress};
use deskshell_ui::presence;

use super::WIDTH;

/// Frames still to come when a slide ends, so the last one shows the card gone. No motion
/// scale makes a frame shorter.
const LAST_FRAMES: Duration = presence::HOLD.saturating_sub(motion::EXIT);

/// A card slides out under the right edge, and then the ones below close up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exit {
    lead: f32,
    start: Instant,
    out: Instant,
    closed: Instant,
    until: Instant,
}

impl Exit {
    /// The card enters the slide's curve where the curve passes `x`, so it never moves back.
    pub fn new(x: f32, now: Instant) -> Self {
        // The inverse of `Easing::In`.
        let lead = (x / WIDTH).clamp(0.0, 1.0).cbrt();
        let out = now + motion::length(motion::EXIT).mul_f32(1.0 - lead);
        Self {
            lead,
            start: now,
            out,
            closed: out + motion::length(motion::ENTER),
            until: out + if motion::off() { Duration::ZERO } else { LAST_FRAMES },
        }
    }

    /// Something stands below, so the owner keeps the card until that has closed up.
    pub(super) fn close_up(&mut self) {
        self.until = self.until.max(self.closed);
    }

    pub(super) fn left(&self, now: Instant) -> Duration {
        self.until
            .saturating_duration_since(now)
    }

    pub fn x(&self, at: Instant) -> f32 {
        if self.is_out(at) {
            return WIDTH;
        }
        let t = progress(at, self.start, self.out - self.start);
        WIDTH * Easing::In.apply(self.lead + (1.0 - self.lead) * t)
    }

    pub fn is_out(&self, at: Instant) -> bool {
        at >= self.out || motion::off()
    }

    fn room(&self, at: Instant) -> f32 {
        if motion::off() {
            return 0.0;
        }
        1.0 - Easing::InOut.apply(progress(at, self.out, self.closed - self.out))
    }

    fn is_closed(&self, at: Instant) -> bool {
        at >= self.closed || motion::off()
    }

    pub(super) fn outlasts(&self, other: &Self) -> bool {
        self.out > other.out
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Stays,
    /// The start may lie ahead, while the surface grows.
    Arrives(Instant),
    Leaves(Exit),
}

impl Place {
    pub fn x(self, at: Instant) -> f32 {
        match self {
            Self::Leaves(exit) => exit.x(at),
            Self::Stays | Self::Arrives(_) => 0.0,
        }
    }

    /// The part of its height a card takes from one below it. Cards that arrive together stand
    /// apart from the start.
    pub fn room(self, below: Self, at: Instant) -> f32 {
        match (self, below) {
            (Self::Stays, _) => 1.0,
            (Self::Arrives(start), Self::Arrives(other)) if start == other => 1.0,
            (Self::Arrives(start), _) => {
                Easing::OutCubic.apply(progress(at, start, motion::length(motion::ENTER)))
            }
            (Self::Leaves(exit), _) => exit.room(at),
        }
    }

    pub fn is_out(self, at: Instant) -> bool {
        matches!(self, Self::Leaves(exit) if exit.is_out(at))
    }

    pub fn waits(self, at: Instant) -> bool {
        matches!(self, Self::Arrives(start) if start > at)
    }

    pub fn leaves(self) -> bool {
        matches!(self, Self::Leaves(_))
    }

    /// Whether the card, or one of those in `below` because of it, has yet to move.
    pub fn moves(self, mut below: impl Iterator<Item = Self>, at: Instant) -> bool {
        match self {
            Self::Stays => false,
            Self::Arrives(start) => {
                at < start + motion::length(motion::ENTER)
                    && below.any(|card| card != self && !card.is_out(at))
            }
            Self::Leaves(exit) => {
                !exit.is_out(at) || (!exit.is_closed(at) && below.any(|card| !card.is_out(at)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use deskshell_ui::anim::motion::{State, isolate};

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn an_exit_slides_out_and_then_closes_up() {
        let _motion = isolate(State::DEFAULT);
        let start = Instant::now();
        let mut exit = Exit::new(0.0, start);
        assert_eq!(exit.x(start), 0.0);
        assert!((exit.x(start + 60 * MS) - WIDTH / 8.0).abs() < 0.01);
        assert!(!exit.is_out(start + 119 * MS));
        assert_eq!(exit.x(start + 120 * MS), WIDTH);
        let place = Place::Leaves(exit);
        for (ms, room) in [(0, 1.0), (120, 1.0), (210, 0.5), (300, 0.0), (900, 0.0)] {
            let at = start + ms * MS;
            assert_eq!(place.room(Place::Stays, at), room, "at {ms} ms");
        }
        assert_eq!(exit.left(start), 170 * MS);
        exit.close_up();
        assert_eq!(exit.left(start + 10 * MS), 290 * MS);
    }

    #[test]
    fn a_short_slide_keeps_its_last_frames() {
        let _motion = isolate(State { scale: 0.25, on: true });
        let start = Instant::now();
        assert_eq!(Exit::new(0.0, start).left(start), 80 * MS);
        let mut exit = Exit::new(0.0, start);
        exit.close_up();
        assert_eq!(
            exit.left(start),
            80 * MS,
            "the close-up is shorter still"
        );
        motion::set_on(false);
        assert_eq!(Exit::new(0.0, start).left(start), Duration::ZERO);
    }

    #[test]
    fn an_exit_goes_on_from_where_the_card_is() {
        let _motion = isolate(State::DEFAULT);
        let start = Instant::now();
        let mut last = Duration::MAX;
        for x in [0.0, 12.0, 130.0, 215.0, 400.0] {
            let exit = Exit::new(x, start);
            assert!((exit.x(start) - x).abs() < 0.01, "from {x}");
            let slide = exit.out - start;
            assert!(slide < last, "less way takes less time");
            last = slide;
            let mut before = x - 0.01;
            for ms in 0..120 {
                let now = exit.x(start + ms * MS);
                assert!(now >= before, "never back");
                before = now;
            }
        }
        let gone = Exit::new(WIDTH + 90.0, start);
        assert!(gone.is_out(start), "swiped past the edge");
    }

    #[test]
    fn an_arrival_makes_room_for_those_that_were_there() {
        let _motion = isolate(State::DEFAULT);
        let start = Instant::now();
        let new = Place::Arrives(start);
        let old = Place::Arrives(start - 900 * MS);
        assert_eq!(new.room(old, start - 5 * MS), 0.0);
        assert_eq!(new.room(old, start), 0.0);
        assert_eq!(new.room(old, start + 90 * MS), 0.875);
        assert_eq!(new.room(old, start + 180 * MS), 1.0);
        assert_eq!(new.room(new, start), 1.0, "arrived together");
        assert!(new.waits(start - MS) && !new.waits(start));
    }

    #[test]
    fn only_what_shows_keeps_the_frames_coming() {
        let _motion = isolate(State::DEFAULT);
        let start = Instant::now();
        let leaves = Place::Leaves(Exit::new(0.0, start));
        let moves = |card: Place, below: &[Place], ms: u32| {
            card.moves(below.iter().copied(), start + ms * MS)
        };
        assert!(moves(leaves, &[], 119));
        assert!(!moves(leaves, &[], 120), "nothing closes up");
        assert!(
            !moves(leaves, &[leaves], 120),
            "they left together"
        );
        assert!(moves(leaves, &[Place::Stays], 299));
        assert!(!moves(leaves, &[Place::Stays], 300));
        let new = Place::Arrives(start);
        assert!(!moves(new, &[new], 0));
        assert!(moves(new, &[new, Place::Stays], 179));
        assert!(!moves(new, &[new, Place::Stays], 180));
        assert!(!moves(Place::Stays, &[Place::Stays], 0));
    }

    #[test]
    fn motion_off_ends_a_running_exit() {
        let _motion = isolate(State::DEFAULT);
        let start = Instant::now();
        let exit = Place::Leaves(Exit::new(0.0, start));
        motion::set_scale(0.0);
        assert!(exit.is_out(start));
        assert_eq!(exit.x(start), WIDTH);
        assert_eq!(exit.room(Place::Stays, start), 0.0);
        assert!(!exit.moves([Place::Stays].into_iter(), start));
        assert_eq!(
            Place::Arrives(start).room(Place::Stays, start),
            1.0
        );
    }
}
