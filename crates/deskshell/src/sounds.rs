//! When a key touch that still waits plays its sound.

use deskshell_auth::touch::TouchState;

/// Follows the overdue waits. Each source counts alone, and each wait plays once.
#[derive(Debug, Default)]
pub struct TouchSound {
    overdue: [bool; 2],
    due: [bool; 2],
    generation: u64,
}

impl TouchSound {
    /// The number of a lock read to ask for, once a wait turned overdue. `silent` at that moment
    /// silences the wait for good.
    pub fn follow(&mut self, touch: &TouchState, silent: bool) -> Option<u64> {
        let mut turned = false;
        let now = [touch.gpg_overdue, touch.u2f_overdue];
        for ((due, before), now) in self
            .due
            .iter_mut()
            .zip(self.overdue)
            .zip(now)
        {
            let starts = now && !before && !silent;
            *due = now && (*due || starts);
            turned |= starts;
        }
        self.overdue = now;
        turned.then(|| {
            self.generation += 1;
            self.generation
        })
    }

    /// Whether to play, once the lock read `generation` answered. A wait that ended meanwhile or
    /// has a newer read plays nothing.
    pub fn answer(&mut self, generation: u64, locked: bool) -> bool {
        if generation != self.generation {
            return false;
        }
        let due = std::mem::take(&mut self.due);
        !locked && due.contains(&true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: TouchState =
        TouchState { gpg: Some(false), u2f: Some(false), gpg_overdue: false, u2f_overdue: false };
    const WAITING: TouchState = TouchState { u2f: Some(true), ..IDLE };
    const U2F: TouchState = TouchState { u2f_overdue: true, ..WAITING };
    const GPG: TouchState = TouchState { gpg: Some(true), gpg_overdue: true, ..IDLE };
    const BOTH: TouchState = TouchState { gpg: Some(true), gpg_overdue: true, ..U2F };

    #[test]
    fn an_overdue_wait_plays_once() {
        let mut sound = TouchSound::default();
        assert_eq!(sound.follow(&WAITING, false), None);
        assert_eq!(sound.follow(&U2F, false), Some(1));
        assert_eq!(sound.follow(&U2F, false), None);
        assert!(sound.answer(1, false));
        assert!(!sound.answer(1, false), "once");
        assert_eq!(sound.follow(&U2F, false), None);
        assert_eq!(sound.follow(&IDLE, false), None);
        assert_eq!(
            sound.follow(&U2F, false),
            Some(2),
            "the next wait"
        );
        assert!(sound.answer(2, false));
    }

    #[test]
    fn a_silent_wait_stays_silent() {
        let mut sound = TouchSound::default();
        assert_eq!(sound.follow(&U2F, true), None);
        assert_eq!(
            sound.follow(&U2F, false),
            None,
            "the reason went away"
        );
        assert!(!sound.answer(0, false));
        assert_eq!(sound.follow(&IDLE, false), None);
        assert_eq!(sound.follow(&U2F, false), Some(1));
    }

    #[test]
    fn a_locked_session_is_silent() {
        let mut sound = TouchSound::default();
        assert_eq!(sound.follow(&U2F, false), Some(1));
        assert!(!sound.answer(1, true));
        assert_eq!(sound.follow(&U2F, false), None);
    }

    #[test]
    fn a_wait_that_ends_during_the_lock_read_is_silent() {
        let mut sound = TouchSound::default();
        assert_eq!(sound.follow(&U2F, false), Some(1));
        assert_eq!(sound.follow(&IDLE, false), None);
        assert!(!sound.answer(1, false));

        assert_eq!(sound.follow(&U2F, false), Some(2));
        sound.follow(&IDLE, false);
        assert_eq!(sound.follow(&U2F, false), Some(3));
        assert!(!sound.answer(2, false), "an old read");
        assert!(sound.answer(3, false));
    }

    #[test]
    fn two_overdue_waits_count_alone() {
        let mut sound = TouchSound::default();
        assert_eq!(sound.follow(&U2F, false), Some(1));
        assert!(sound.answer(1, false));
        assert_eq!(sound.follow(&BOTH, false), Some(2));
        assert_eq!(
            sound.follow(&U2F, false),
            None,
            "the GPG wait ended"
        );
        assert!(
            !sound.answer(2, false),
            "the U2F wait played before"
        );

        assert_eq!(sound.follow(&BOTH, false), Some(3));
        assert_eq!(sound.follow(&GPG, false), None);
        assert!(sound.answer(3, false), "the GPG wait goes on");
    }

    #[test]
    fn two_reads_at_once_play_one_sound() {
        let mut sound = TouchSound::default();
        assert_eq!(sound.follow(&U2F, false), Some(1));
        assert_eq!(sound.follow(&BOTH, false), Some(2));
        assert!(!sound.answer(1, false));
        assert!(sound.answer(2, false));
    }
}
