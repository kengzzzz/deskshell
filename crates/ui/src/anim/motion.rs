//! The motion tokens, and the one scale and switch that every transition follows.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

pub const QUICK: Duration = Duration::from_millis(90);
pub const SHORT: Duration = Duration::from_millis(140);
pub const ENTER: Duration = Duration::from_millis(180);
pub const EXIT: Duration = Duration::from_millis(120);
pub const TRAVEL: Duration = Duration::from_millis(220);

pub const MAX_SCALE: f32 = 100.0;

static SCALE: AtomicU32 = AtomicU32::new(State::DEFAULT.scale.to_bits());
static ON: AtomicBool = AtomicBool::new(State::DEFAULT.on);

thread_local! {
    static OWN: Cell<Option<State>> = const { Cell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State {
    pub scale: f32,
    pub on: bool,
}

impl State {
    pub const DEFAULT: Self = Self { scale: 1.0, on: true };

    pub fn off(self) -> bool {
        self.pace() == 0.0
    }

    pub fn length(self, length: Duration) -> Duration {
        length.mul_f64(self.pace())
    }

    pub(super) fn pace(self) -> f64 {
        if self.on { f64::from(self.scale) } else { 0.0 }
    }
}

pub fn current() -> State {
    OWN.get().unwrap_or_else(|| State {
        scale: f32::from_bits(SCALE.load(Ordering::Relaxed)),
        on: ON.load(Ordering::Relaxed),
    })
}

/// How long a transition takes now, zero with motion off. Never for a loop's period, which
/// is divided by, or for a wait.
pub fn length(length: Duration) -> Duration {
    current().length(length)
}

pub fn off() -> bool {
    current().off()
}

/// From 0 to [`MAX_SCALE`].
pub fn set_scale(scale: f32) {
    debug_assert!((0.0..=MAX_SCALE).contains(&scale), "{scale}");
    match OWN.get() {
        Some(own) => OWN.set(Some(State { scale, ..own })),
        None => SCALE.store(scale.to_bits(), Ordering::Relaxed),
    }
}

pub fn set_on(on: bool) {
    match OWN.get() {
        Some(own) => OWN.set(Some(State { on, ..own })),
        None => ON.store(on, Ordering::Relaxed),
    }
}

/// For tests, which share the process: until the guard drops, this thread reads and sets only
/// its own state.
pub fn isolate(state: State) -> Isolated {
    Isolated { before: OWN.replace(Some(state)), _thread: PhantomData }
}

#[must_use]
#[derive(Debug)]
pub struct Isolated {
    before: Option<State>,
    // Not `Send`, so it drops on the thread it changed.
    _thread: PhantomData<*const ()>,
}

impl Drop for Isolated {
    fn drop(&mut self) {
        OWN.set(self.before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn scale_one_changes_no_length() {
        for ms in 0..10_000 {
            assert_eq!(State::DEFAULT.length(ms * MS), ms * MS);
        }
    }

    #[test]
    fn the_scale_stretches_and_shrinks() {
        let at = |scale| State { scale, on: true };
        assert_eq!(at(2.0).length(SHORT), 280 * MS);
        assert_eq!(at(0.5).length(SHORT), 70 * MS);
        assert_eq!(
            at(MAX_SCALE).length(TRAVEL),
            Duration::from_secs(22)
        );
        assert!(!at(0.5).off());
    }

    #[test]
    fn scale_zero_and_the_switch_turn_motion_off() {
        for state in [
            State { scale: 0.0, on: true },
            State { scale: -0.0, on: true },
            State { scale: 1.0, on: false },
            State { scale: 0.0, on: false },
        ] {
            assert!(state.off(), "{state:?}");
            assert_eq!(state.length(ENTER), Duration::ZERO);
        }
    }

    #[test]
    fn a_guard_keeps_its_changes_to_its_thread() {
        let shared = current();
        let outer = isolate(State { scale: 2.0, on: true });
        set_on(false);
        assert_eq!(current(), State { scale: 2.0, on: false });
        {
            let _inner = isolate(State::DEFAULT);
            set_scale(0.0);
            assert!(off());
            assert_eq!(length(QUICK), Duration::ZERO);
        }
        assert_eq!(current(), State { scale: 2.0, on: false });
        let other = std::thread::spawn(current)
            .join()
            .unwrap();
        assert_eq!(other, shared);
        drop(outer);
        assert_eq!(current(), shared);
    }
}
