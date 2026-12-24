//! The time for a widget that learns of a change in `diff`, where no frame says it.

use std::cell::Cell;
use std::time::Instant;

thread_local! {
    static OWN: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// A change starts its motion now and not on its first frame, so a surface that gets no frames
/// shows the end when they return.
pub fn now() -> Instant {
    OWN.get().unwrap_or_else(Instant::now)
}

/// For tests, which draw at made-up instants: the time is `now` while `build` runs.
pub fn at<R>(now: Instant, build: impl FnOnce() -> R) -> R {
    let before = OWN.replace(Some(now));
    let built = build();
    OWN.set(before);
    built
}
