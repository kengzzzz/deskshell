//! The process's motion state, in a binary of its own because the test changes it for all.

use std::thread;
use std::time::Duration;

use deskshell_ui::anim::motion::{self, SHORT, State};

#[test]
fn every_thread_follows_the_process() {
    assert_eq!(motion::current(), State::DEFAULT);
    motion::set_scale(0.5);
    let length = thread::spawn(|| motion::length(SHORT))
        .join()
        .unwrap();
    assert_eq!(length, Duration::from_millis(70));
    motion::set_on(false);
    assert!(
        thread::spawn(motion::off)
            .join()
            .unwrap()
    );
    motion::set_on(true);
    motion::set_scale(1.0);
    assert_eq!(motion::current(), State::DEFAULT);
}
