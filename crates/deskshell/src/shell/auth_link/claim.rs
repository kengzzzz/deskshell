//! When an auth prompt asks for the keyboard, leaves it to others, or says that it is without it.

use std::time::{Duration, Instant};

use deskshell_ui::anim::clock;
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
/// How long a prompt is without the keyboard before it says so. A toast that closes and an unlock
/// take it for up to 110 ms.
pub(super) const AWAY: Duration = Duration::from_millis(300);
/// The names of the shell's own layers. No panel opens over a prompt, so they are no launchers.
/// One that was open under it can still take the keyboard on a click, and its close asks nothing.
const OWN: &str = "deskshell-";

#[derive(Debug)]
pub(super) struct Claim {
    locked: bool,
    asking: bool,
    tries: u8,
    since: Option<Instant>,
    /// Stays while the prompt asks because of this loss, and not because of an unlock.
    lost: Option<Instant>,
    /// The layer that closed took the keyboard with it, and did not have it before.
    robbed: bool,
    closed: Option<Instant>,
    /// Layers of other programs that opened over the prompt. One of them can have the keyboard, and
    /// Hyprland does not tell which.
    over: Vec<String>,
    has: bool,
    /// Before its first frame a prompt cannot have the keyboard yet.
    drawn: bool,
    away: Option<Instant>,
}

impl Claim {
    pub(super) fn new() -> Self {
        Self {
            locked: false,
            asking: false,
            tries: TRIES,
            since: None,
            lost: None,
            robbed: false,
            closed: None,
            over: Vec::new(),
            has: false,
            drawn: false,
            away: None,
        }
    }

    pub(super) fn is_locked(&self) -> bool {
        self.locked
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
        self.over.clear();
        self.has = false;
        self.drawn = false;
        self.away = None;
    }

    pub(super) fn prompt_drawn(&mut self) {
        self.drawn = true;
        self.watch();
    }

    /// Since when the prompt on the screen is without the keyboard. Nothing asks for the keyboard
    /// because of it, since that would close the menu that has it.
    pub(super) fn away_since(&self) -> Option<Instant> {
        self.away
    }

    pub(super) fn is_away(&self) -> bool {
        self.away
            .is_some_and(|since| clock::now() >= since + AWAY)
    }

    fn watch(&mut self) {
        if self.has || self.locked || !self.drawn {
            self.away = None;
        } else {
            self.away.get_or_insert_with(clock::now);
        }
    }

    pub(super) fn lock_changed(&mut self, locked: bool) {
        self.locked = locked;
        self.asking = !locked;
        self.lost = None;
        self.tries = TRIES;
        self.away = None;
        self.watch();
    }

    pub(super) fn keyboard_moved(&mut self, has: bool, at: Instant) {
        self.has = has;
        self.watch();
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
                self.blame(false);
            }
        }
    }

    fn loss_ends(&mut self) {
        if self.lost.take().is_some() {
            self.asking = false;
        }
    }

    pub(super) fn layer_opened(&mut self, namespace: String) {
        if namespace.starts_with(OWN) {
            return;
        }
        self.over.push(namespace);
        // A launcher can start the next one. That has the keyboard now, and its close asks again.
        // After a theft it is more likely a popup that wants no keyboard.
        if self.lost.is_some() && !self.robbed {
            self.asking = false;
        }
    }

    /// A launcher that had the keyboard leaves it to a window or to nobody, unless the pointer is
    /// on the prompt. A layer that was open before the prompt can have taken it too, so it counts.
    pub(super) fn layer_closed(&mut self, namespace: &str, at: Instant) {
        self.closed = Some(at);
        if let Some(index) = self
            .over
            .iter()
            .position(|open| open == namespace)
        {
            self.over.swap_remove(index);
        }
        self.blame(!namespace.starts_with(OWN) && self.over.is_empty());
    }

    /// Hyprland 0.57.2 gives the keyboard to the last focused window when a layer closes under the
    /// pointer, also while a prompt has it. It does so in other cases too, but from here those look
    /// like a menu that took the keyboard on purpose. So only a closed layer starts the clock.
    fn blame(&mut self, was_last_over: bool) {
        // This loss has its cause. A layer that closes now can be the cause of the next one.
        if self.asking {
            return;
        }
        let (Some(lost), Some(closed)) = (self.lost, self.closed) else {
            return;
        };
        let apart = lost.max(closed) - lost.min(closed);
        if was_last_over || apart <= SAME_MOMENT {
            info!(
                ?apart,
                "a closed layer took the keyboard of an auth surface"
            );
            self.closed = None;
            self.robbed = apart <= SAME_MOMENT;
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

    const TOAST: &str = "deskshell-toasts";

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
        claim.layer_closed(TOAST, start + ms(700));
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
        claim.layer_closed(TOAST, start);
        assert!(claim.step(false));
        claim.keyboard_moved(true, start);
        assert!(!claim.step(true));
        assert_eq!(claim.tries(), TRIES - 1);
    }

    #[test]
    fn a_layer_that_closes_while_the_prompt_asks_counts_for_the_next_loss() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.layer_closed(TOAST, start);
        claim.keyboard_moved(false, start);
        assert!(claim.step(false));
        // Hyprland sent the enter before this close, but the close is read first.
        claim.layer_closed(TOAST, start + ms(52));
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
        claim.layer_closed(TOAST, start);
        assert!(claim.asking());
        claim.prompt_opens();
        assert!(!claim.asking());

        claim.lock_changed(false);
        claim.prompt_opens();
        assert!(claim.asking(), "an unlock is for the new one too");
    }

    /// Of a prompt that lost the keyboard a second after it got it, with what opened over it.
    fn lost(over: &[&str], at: Instant) -> Claim {
        let mut claim = held(at);
        for name in over {
            claim.layer_opened(String::from(*name));
        }
        claim.keyboard_moved(false, at + ms(1000));
        claim
    }

    #[test]
    fn a_prompt_asks_when_the_launcher_over_it_closes() {
        let start = Instant::now();
        let mut claim = lost(&["launcher"], start);
        claim.layer_opened(String::from(TOAST));
        claim.layer_closed(TOAST, start + ms(3000));
        claim.layer_closed("wallpaper", start + ms(4000));
        assert!(
            !claim.asking(),
            "nothing while the launcher is open"
        );
        claim.layer_opened(String::from(TOAST));
        claim.layer_closed("launcher", start + ms(5000));
        assert!(claim.asking());
        claim.layer_opened(String::from(TOAST));
        assert!(claim.asking(), "a toast is no launcher");

        claim.keyboard_moved(true, start + ms(5050));
        claim.keyboard_moved(false, start + ms(5060));
        assert!(!claim.asking(), "a menu right after it");
    }

    #[test]
    fn a_launcher_that_leaves_the_prompt_its_keyboard_starts_nothing() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.layer_opened(String::from("launcher"));
        claim.layer_closed("launcher", start + ms(1000));
        claim.keyboard_moved(false, start + ms(2000));
        assert!(!claim.asking());
    }

    #[test]
    fn a_prompt_waits_for_every_layer_over_it() {
        let start = Instant::now();
        for (first, second) in [("launcher", "launcher"), ("launcher", "selection")] {
            let mut claim = lost(&[first], start);
            claim.layer_opened(String::from(second));
            claim.layer_closed(first, start + ms(2000));
            assert!(!claim.asking(), "{second} has the keyboard");
            claim.layer_closed(second, start + ms(3000));
            assert!(claim.asking(), "{second}");
        }
    }

    #[test]
    fn a_launcher_that_starts_another_one_leaves_it_the_keyboard() {
        let start = Instant::now();
        let mut claim = lost(&["launcher"], start);
        claim.layer_closed("launcher", start + ms(3000));
        assert!(claim.asking());
        claim.layer_opened(String::from("selection"));
        assert!(!claim.asking());
        claim.layer_closed("selection", start + ms(5000));
        assert!(claim.asking());

        let mut claim = held(start);
        claim.lock_changed(false);
        claim.layer_opened(String::from("launcher"));
        assert!(
            claim.asking(),
            "the prompt goes first after an unlock"
        );
    }

    #[test]
    fn a_popup_that_opens_right_after_a_theft_does_not_stop_the_clock() {
        let start = Instant::now();
        for toast in [TOAST, "notifications"] {
            let mut claim = held(start);
            claim.layer_opened(String::from(toast));
            claim.layer_closed(toast, start + ms(1000));
            claim.keyboard_moved(false, start + ms(1005));
            claim.layer_opened(String::from("volume"));
            assert!(claim.asking(), "{toast}");
            assert!(claim.step(false));
        }
    }

    #[test]
    fn a_launcher_can_take_the_keyboard_long_after_it_opened_and_again() {
        let start = Instant::now();
        let mut claim = held(start);
        claim.layer_opened(String::from("launcher"));
        claim.keyboard_moved(false, start + ms(5000));
        claim.keyboard_moved(true, start + ms(6000));
        claim.keyboard_moved(false, start + ms(7000));
        assert!(!claim.asking());
        claim.layer_closed("launcher", start + ms(9000));
        assert!(claim.asking());
    }

    #[test]
    fn a_layer_that_was_open_before_the_prompt_can_take_the_keyboard_too() {
        let start = Instant::now();
        let mut claim = Claim::new();
        claim.layer_opened(String::from("popover"));
        claim.prompt_opens();
        claim.keyboard_moved(true, start);
        claim.keyboard_moved(false, start + ms(5000));
        claim.layer_closed("popover", start + ms(9000));
        assert!(claim.asking());

        let mut claim = lost(&["popover"], start);
        claim.prompt_opens();
        claim.keyboard_moved(true, start + ms(2000));
        claim.layer_opened(String::from("launcher"));
        claim.keyboard_moved(false, start + ms(5000));
        claim.layer_closed("launcher", start + ms(9000));
        assert!(
            claim.asking(),
            "a new prompt waits only for what opened over it"
        );
    }

    #[test]
    fn a_prompt_is_away_only_after_a_while_without_the_keyboard() {
        let start = Instant::now();
        let away = |claim: &Claim, at| clock::at(start + ms(at), || claim.is_away());
        let does = |claim: &mut Claim, at, act: fn(&mut Claim)| {
            clock::at(start + ms(at), || act(claim));
        };
        let moved = |claim: &mut Claim, at, has| {
            clock::at(start + ms(at), || {
                claim.keyboard_moved(has, clock::now());
            });
        };

        let mut claim = Claim::new();
        claim.prompt_opens();
        assert!(!away(&claim, 5000), "not on the screen yet");
        does(&mut claim, 5000, Claim::prompt_drawn);
        assert!(
            !away(&claim, 5299),
            "it may still get the keyboard"
        );
        assert!(away(&claim, 5300), "it never got it");
        does(&mut claim, 5400, Claim::prompt_drawn);
        assert!(away(&claim, 5400));
        moved(&mut claim, 6000, true);
        assert!(!away(&claim, 9000));

        moved(&mut claim, 10_000, false);
        moved(&mut claim, 10_110, true);
        assert!(!away(&claim, 10_300), "a toast that closed");

        moved(&mut claim, 11_000, false);
        assert!(!away(&claim, 11_299));
        assert!(away(&claim, 11_300), "a menu");

        does(&mut claim, 12_000, |claim| {
            claim.lock_changed(true)
        });
        assert!(!away(&claim, 20_000), "nobody types into it now");
        does(&mut claim, 20_000, |claim| {
            claim.lock_changed(false)
        });
        assert!(!away(&claim, 20_299), "the unlock gives it back");
        assert!(away(&claim, 20_300));

        does(&mut claim, 21_000, Claim::prompt_opens);
        assert!(!away(&claim, 30_000), "that was the last prompt");
    }

    #[test]
    fn what_the_shell_closes_itself_frees_no_keyboard() {
        let start = Instant::now();
        let mut claim = lost(&[], start);
        claim.layer_opened(String::from(TOAST));
        claim.layer_closed(TOAST, start + ms(3000));
        assert!(!claim.asking(), "a toast while a menu is open");
    }
}
