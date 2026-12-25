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
        self.loss_ends();
    }

    pub(super) fn lock_changed(&mut self, locked: bool) {
        self.locked = locked;
        self.asking = !locked;
        self.lost = None;
        self.tries = TRIES;
    }

    pub(super) fn keyboard_moved(&mut self, has: bool, at: Instant) {
        if has {
            self.loss_ends();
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

    fn loss_ends(&mut self) {
        if self.lost.take().is_some() {
            self.asking = false;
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
        // This loss has its cause. A layer that closes now can be the cause of the next one.
        if self.asking {
            return;
        }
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
        if !self.asking {
            return false;
        }
        let left = self.tries.checked_sub(1);
        self.tries = left.unwrap_or(0);
        if has && self.tries == 0 {
            // Only the clock of an unlock gets here with the keyboard in hand. Its tries were
            // spent on nothing, so the next loss has them all.
            self.tries = TRIES;
            self.stop();
        } else if left.is_none() {
            self.stop();
        }
        left.is_some() && !has
    }

    /// No prompt is open.
    pub(super) fn stop(&mut self) {
        self.asking = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// Of a prompt that has the keyboard since `at`.
    fn held(at: Instant) -> Claim {
        let mut claim = Claim::new();
        claim.prompt_opens();
        claim.keyboard_moved(true, at);
        claim
    }

    /// Steps until the clock stops. How often the prompt asked.
    fn run(claim: &mut Claim, has: bool) -> u8 {
        let mut asked = 0;
        for _ in 0..=TRIES {
            asked += u8::from(claim.step(has));
        }
        assert!(!claim.asking(), "the clock stops");
        asked
    }

    #[test]
    fn an_unlock_leaves_a_prompt_with_the_keyboard_all_its_tries() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.lock_changed(true);
        claim.keyboard_moved(false, start);
        claim.lock_changed(false);
        assert!(claim.step(false));
        claim.keyboard_moved(true, start);
        for _ in 1..TRIES - 1 {
            assert!(!claim.step(true));
            assert!(
                claim.asking(),
                "the leave of the lock can be read late"
            );
        }
        assert!(!claim.step(true));
        assert!(
            !claim.asking(),
            "it ends with the last try, so no tick is left without one"
        );
        assert_eq!(claim.tries(), TRIES);

        claim.keyboard_moved(false, start + ms(700));
        claim.layer_closed(start + ms(700));
        assert_eq!(run(&mut claim, false), TRIES);
        assert_eq!(claim.tries(), 0, "an unlock fills them once");
    }

    #[test]
    fn the_last_try_of_an_unlock_can_be_the_one_that_lands() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.lock_changed(true);
        claim.keyboard_moved(false, start);
        claim.lock_changed(false);
        for _ in 0..TRIES {
            assert!(claim.step(false));
        }
        claim.keyboard_moved(true, start);
        assert_eq!(run(&mut claim, true), 0);
        assert_eq!(claim.tries(), TRIES);
    }

    #[test]
    fn a_tick_behind_the_enter_fills_no_tries() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.keyboard_moved(false, start);
        claim.layer_closed(start);
        assert!(claim.step(false));
        claim.keyboard_moved(true, start);
        assert!(!claim.step(true));
        assert_eq!(claim.tries(), TRIES - 1);
    }

    #[test]
    fn a_layer_that_closes_while_the_prompt_asks_counts_for_the_next_loss() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.layer_closed(start);
        claim.keyboard_moved(false, start);
        assert!(claim.step(false));
        // Hyprland sent the enter before this close, but the close is read first.
        claim.layer_closed(start + ms(52));
        claim.keyboard_moved(true, start + ms(53));
        assert!(!claim.asking());
        claim.keyboard_moved(false, start + ms(54));
        assert!(claim.asking());

        claim.keyboard_moved(true, start + ms(55));
        claim.keyboard_moved(false, start + ms(56));
        assert!(!claim.asking(), "and for that one only");
    }

    #[test]
    fn a_prompt_that_replaces_one_without_the_keyboard_starts_at_rest() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.keyboard_moved(false, start);
        claim.layer_closed(start);
        assert!(claim.asking());
        claim.prompt_opens();
        assert!(!claim.asking());

        claim.lock_changed(false);
        claim.prompt_opens();
        assert!(claim.asking(), "an unlock is for the new one too");
    }
}
