//! The logind client against a fake `org.freedesktop.login1` on a private bus.

mod common;

use std::os::fd::AsFd;
use std::time::Duration;

use common::fakes::{Logind as FakeLogind, Lookup, SESSION_ID, SESSION_PATH, hung_up};
use common::{PrivateBus, until, within};
use deskshell_idle::logind::{Logind, Signal};
use rustix::io::FdFlags;

async fn start(lookup: Lookup) -> (PrivateBus, FakeLogind, Logind) {
    let bus = PrivateBus::start();
    let fake = FakeLogind::start(bus.connect().await, lookup, false).await;
    let logind = Logind::connect(&bus.connect().await, 4242)
        .await
        .expect("a session");
    (bus, fake, logind)
}

#[tokio::test]
async fn finds_the_session_of_the_process() {
    let (_bus, _fake, logind) = start(Lookup::ByProcess).await;
    assert_eq!(logind.session_id(), SESSION_ID);
    assert_eq!(logind.session_path().as_str(), SESSION_PATH);
}

#[tokio::test]
async fn falls_back_to_the_display_session() {
    let (_bus, _fake, logind) = start(Lookup::ByDisplay).await;
    assert_eq!(logind.session_id(), SESSION_ID);
    assert_eq!(logind.session_path().as_str(), SESSION_PATH);
}

#[tokio::test]
async fn no_session_is_an_error() {
    let bus = PrivateBus::start();
    let _fake = FakeLogind::start(bus.connect().await, Lookup::NoSession, false).await;
    let err = Logind::connect(&bus.connect().await, 4242)
        .await
        .err()
        .expect("no session");
    assert!(err.contains("no display session"), "{err}");
}

/// Each kind keeps its order. Kinds come on separate streams and may interleave, which the
/// machine does not depend on.
#[tokio::test]
async fn every_signal_arrives_and_each_kind_in_order() {
    let (_bus, fake, logind) = start(Lookup::ByProcess).await;
    let (mut signals, _task) = logind.subscribe().await.unwrap();
    fake.lock().await;
    fake.unlock().await;
    fake.prepare_for_sleep(true).await;
    fake.prepare_for_sleep(false).await;
    fake.set_block_inhibited("sleep:idle")
        .await;
    fake.set_block_inhibited("sleep").await;
    let mut seen = Vec::new();
    for _ in 0..6 {
        seen.push(within(signals.recv()).await.unwrap());
    }
    let position = |signal: Signal| {
        seen.iter()
            .position(|seen| *seen == signal)
            .unwrap_or_else(|| panic!("{signal:?} missing from {seen:?}"))
    };
    position(Signal::Lock);
    position(Signal::Unlock);
    assert!(position(Signal::PrepareForSleep(true)) < position(Signal::PrepareForSleep(false)));
    assert!(position(Signal::IdleBlocked(true)) < position(Signal::IdleBlocked(false)));
}

#[tokio::test]
async fn block_inhibited_is_read_at_start() {
    let (_bus, fake, logind) = start(Lookup::ByProcess).await;
    assert!(!logind.idle_blocked().await.unwrap());
    fake.state
        .lock()
        .unwrap()
        .block_inhibited = String::from("handle-power-key:idle");
    assert!(logind.idle_blocked().await.unwrap());
}

#[tokio::test]
async fn an_invalidated_block_inhibited_never_holds_back_other_signals() {
    let (_bus, fake, logind) = start(Lookup::ByProcess).await;
    let (mut signals, _task) = logind.subscribe().await.unwrap();
    // A read now would hang for 30 s.
    fake.state.lock().unwrap().block_hang = true;
    fake.invalidate_block_inhibited().await;
    fake.lock().await;
    fake.prepare_for_sleep(true).await;
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.push(within(signals.recv()).await.unwrap());
    }
    for signal in [Signal::IdleStale, Signal::Lock, Signal::PrepareForSleep(true)] {
        assert!(
            seen.contains(&signal),
            "{signal:?} missing from {seen:?}"
        );
    }
}

#[tokio::test]
async fn the_sleep_delay_is_one_end_of_a_pipe_that_closes_when_dropped() {
    let (_bus, fake, logind) = start(Lookup::ByProcess).await;
    let fd = logind.inhibit_sleep().await.unwrap();
    let flags = rustix::io::fcntl_getfd(fd.as_fd()).unwrap();
    assert!(flags.contains(FdFlags::CLOEXEC));
    {
        let state = fake.state.lock().unwrap();
        assert_eq!(state.inhibits.len(), 1);
        assert_eq!(
            state.inhibits[0].0,
            "sleep|deskshell|Lock the screen before sleep|delay"
        );
    }
    // Every copy counts: one left in a zbus message would keep logind waiting.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!fake.closed(0));
    drop(fd);
    assert!(fake.closed(0));
}

#[tokio::test]
async fn a_refused_sleep_delay_is_an_error() {
    let (_bus, fake, logind) = start(Lookup::ByProcess).await;
    fake.state
        .lock()
        .unwrap()
        .refuse_inhibit = true;
    assert!(logind.inhibit_sleep().await.is_err());
}

#[tokio::test]
async fn suspend_is_not_interactive() {
    let (_bus, fake, logind) = start(Lookup::ByProcess).await;
    logind.suspend().await.unwrap();
    assert_eq!(fake.state.lock().unwrap().suspends, [false]);
}

#[tokio::test]
async fn a_lost_bus_ends_the_signals() {
    let (bus, _fake, logind) = start(Lookup::ByProcess).await;
    let (mut signals, _task) = logind.subscribe().await.unwrap();
    drop(bus);
    assert_eq!(within(signals.recv()).await, Some(Signal::Lost));
}

#[tokio::test]
async fn hung_up_sees_a_closed_writer() {
    let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
    assert!(!hung_up(&read));
    drop(write);
    // A child that a parallel test forks holds the write end until its exec.
    until("the hangup", || hung_up(&read)).await;
}
