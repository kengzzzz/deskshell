//! When an auth prompt asks for the keyboard, and when it leaves it to others.

use std::time::{Duration, Instant};

use tracing::info;

/// How often a prompt that should have the keyboard asks for it, and how many times.
pub(super) const EVERY: Duration = Duration::from_millis(50);
pub(super) const TRIES: u8 = 10;
/// How long it must keep the keyboard to get its tries back. Without this a prompt and another
/// client could take it from each other without end.
pub(super) const KEPT: Duration = Duration::from_secs(1);
/// A layer that closed this close to the loss of the keyboard caused it. The two come over two
/// sockets, so either can be read first. Measured up to 7 ms apart, and 25 ms under full load.
pub(super) const SAME_MOMENT: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub(super) struct Claim {
    locked: bool,
    asking: bool,
    tries: u8,
    since: Option<Instant>,
    /// Stays while the prompt asks because of this loss, and not because of an unlock.
    lost: Option<Instant>,
    closed: Option<Instant>,
}

impl Claim {
    pub(super) fn new() -> Self {
        Self { locked: false, asking: false, tries: TRIES, since: None, lost: None, closed: None }
    }

    /// The clock runs.
    pub(super) fn asking(&self) -> bool {
        self.asking
    }

    #[cfg(test)]
    pub(super) fn tries(&self) -> u8 {
        self.tries
    }

    pub(super) fn prompt_opens(&mut self) {
        self.tries = TRIES;
        self.lost = None;
    }

    pub(super) fn lock_changed(&mut self, locked: bool) {
        self.locked = locked;
        self.asking = !locked;
        self.lost = None;
        self.tries = TRIES;
    }

    pub(super) fn keyboard_moved(&mut self, has: bool, at: Instant) {
        if has {
            if self.lost.take().is_some() {
                self.asking = false;
            }
            self.since = Some(at);
        } else if !self.locked {
            let since = self.since.take();
            if since.is_some_and(|since| at - since >= KEPT) {
                self.tries = TRIES;
            }
            if !self.asking {
                self.lost = Some(at);
                self.blame();
            }
        }
    }

    pub(super) fn layer_closed(&mut self, at: Instant) {
        self.closed = Some(at);
        self.blame();
    }

    /// Hyprland 0.57.2 gives the keyboard to the last focused window when a layer closes under the
    /// pointer, also while a prompt has it. Only that starts the clock, so a menu or a launcher
    /// that takes the keyboard on purpose keeps it.
    fn blame(&mut self) {
        let (Some(lost), Some(closed)) = (self.lost, self.closed) else {
            return;
        };
        let apart = lost.max(closed) - lost.min(closed);
        if apart <= SAME_MOMENT {
            info!(
                ?apart,
                "a closed layer took the keyboard of an auth surface"
            );
            self.closed = None;
            self.asking = true;
        }
    }

    /// Spends one try. Whether the open prompt asks now.
    pub(super) fn step(&mut self, has: bool) -> bool {
        let left = self
            .tries
            .checked_sub(1)
            .filter(|_| self.asking);
        let Some(left) = left else {
            self.asking = false;
            return false;
        };
        self.tries = left;
        !has
    }

    /// No prompt is open.
    pub(super) fn stop(&mut self) {
        self.asking = false;
    }
}
