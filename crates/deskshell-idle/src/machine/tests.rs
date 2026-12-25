//! Table tests of the idle state machine.

use super::*;

struct Run {
    machine: Machine,
    out: Vec<Effect>,
}

impl Run {
    fn new(lock_before_sleep: bool) -> Self {
        Self { machine: Machine::new(lock_before_sleep), out: Vec::new() }
    }

    /// Started and unlocked, with the display on and the first sleep delay held when it is
    /// wanted.
    fn started(lock_before_sleep: bool) -> Self {
        let mut run = Self::new(lock_before_sleep);
        let effects = run.send(Event::Started { locked: false });
        assert_eq!(effects[0], Effect::Arm { generation: 1 });
        let (call, on) = dpms(&effects);
        assert!(on);
        if lock_before_sleep {
            let id = take_id(&effects);
            assert_eq!(
                run.send(Event::InhibitorDone { id, ok: true }),
                [Effect::Ready]
            );
        } else {
            assert_eq!(effects[2..], [Effect::Ready]);
        }
        assert!(
            run.send(Event::DpmsDone { id: call, ok: true })
                .is_empty()
        );
        run
    }

    fn send(&mut self, event: Event) -> Vec<Effect> {
        self.out.clear();
        self.machine
            .handle(event, &mut self.out);
        self.out.clone()
    }

    fn generation(&self) -> u64 {
        self.machine.generation()
    }

    fn idled(&mut self, step: Step) -> Vec<Effect> {
        let generation = self.generation();
        self.send(Event::Idled { generation, step })
    }

    fn resumed(&mut self, step: Step) -> Vec<Effect> {
        let generation = self.generation();
        self.send(Event::Resumed { generation, step })
    }

    fn due(&mut self, step: Step) -> Vec<Effect> {
        let effects = self.idled(step);
        let id = query_id(&effects);
        self.send(Event::Media { id, playing: false })
    }

    fn lock_call(&mut self) -> u64 {
        let effects = self.due(Step::Lock);
        start_id(&effects)
    }

    /// Returns the watcher and the "off" call.
    fn display_off(&mut self) -> (u64, u64) {
        let effects = self.due(Step::DisplayOff);
        let [Effect::WatchWake { id: wake }] = effects[..] else {
            panic!("unexpected {effects:?}");
        };
        let effects = self.send(Event::WakeIdled { id: wake });
        let [Effect::Dpms { id: call, on: false }] = effects[..] else {
            panic!("unexpected {effects:?}");
        };
        (wake, call)
    }

    fn display_is_off(&mut self) -> u64 {
        let (wake, call) = self.display_off();
        assert!(
            self.send(Event::DpmsDone { id: call, ok: true })
                .is_empty()
        );
        wake
    }

    fn confirm(&mut self, effects: &[Effect]) -> Vec<Effect> {
        let id = sync_id(effects);
        self.send(Event::Synced { id })
    }

    fn held(&self) -> Vec<u64> {
        self.machine.held_inhibitors()
    }
}

fn sync_id(effects: &[Effect]) -> u64 {
    let ids: Vec<u64> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Sync { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 1, "expected one sync in {effects:?}");
    ids[0]
}

fn dpms(effects: &[Effect]) -> (u64, bool) {
    let calls: Vec<(u64, bool)> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Dpms { id, on } => Some((*id, *on)),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls.len(),
        1,
        "expected one dpms call in {effects:?}"
    );
    calls[0]
}

fn woken(effects: &[Effect], wake: u64) -> u64 {
    assert_eq!(
        effects[0],
        Effect::EndWake { id: wake },
        "{effects:?}"
    );
    let (call, on) = dpms(effects);
    assert!(on);
    call
}

fn woke_watcher(effects: &[Effect]) -> u64 {
    let ids: Vec<u64> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::WatchWake { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.len(),
        1,
        "expected one watcher in {effects:?}"
    );
    ids[0]
}

fn query_id(effects: &[Effect]) -> u64 {
    match effects {
        [Effect::QueryMedia { id }] => *id,
        _ => panic!("expected one media query, got {effects:?}"),
    }
}

fn start_id(effects: &[Effect]) -> u64 {
    let ids: Vec<u64> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartLock { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.len(),
        1,
        "expected one lock start in {effects:?}"
    );
    ids[0]
}

fn take_id(effects: &[Effect]) -> u64 {
    let ids: Vec<u64> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::TakeInhibitor { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.len(),
        1,
        "expected one inhibitor take in {effects:?}"
    );
    ids[0]
}

fn timer(effects: &[Effect]) -> (u64, Duration) {
    let timers: Vec<(u64, Duration)> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Timer { id, after } => Some((*id, *after)),
            _ => None,
        })
        .collect();
    assert_eq!(
        timers.len(),
        1,
        "expected one timer in {effects:?}"
    );
    timers[0]
}

fn releases(effects: &[Effect]) -> Vec<u64> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::ReleaseInhibitor { id } => Some(*id),
            _ => None,
        })
        .collect()
}

fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

#[test]
fn each_step_runs_once_per_idle_period() {
    let mut run = Run::started(false);
    let call = run.lock_call();
    assert!(
        run.send(Event::LockDone { id: call, ok: true })
            .is_empty()
    );

    run.display_is_off();

    assert_eq!(run.due(Step::Suspend), [Effect::Suspend]);

    // A second idled without a resumed is a protocol error and runs nothing.
    assert!(run.idled(Step::Lock).is_empty());

    assert!(run.resumed(Step::Lock).is_empty());
    assert!(run.resumed(Step::Suspend).is_empty());
    let call = run.lock_call();
    assert!(call > 0);
}

#[test]
fn events_from_an_old_generation_are_dropped() {
    let mut run = Run::started(false);
    assert!(
        run.send(Event::Idled { generation: 0, step: Step::Lock })
            .is_empty()
    );
    assert!(
        run.send(Event::Idled { generation: 7, step: Step::Lock })
            .is_empty()
    );

    run.send(Event::Cookies(true));
    assert!(run.idled(Step::Lock).is_empty());
    let id = query_id(&run.send(Event::Cookies(false)));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );

    assert!(
        run.send(Event::Idled { generation: 1, step: Step::DisplayOff })
            .is_empty()
    );
    assert!(
        run.send(Event::Resumed { generation: 1, step: Step::Lock })
            .is_empty()
    );
    assert_eq!(query_id(&run.idled(Step::Lock)), id + 1);
}

#[test]
fn a_step_due_while_a_cookie_is_held_is_skipped_and_the_end_rearms() {
    let mut run = Run::started(false);
    assert!(
        run.send(Event::Cookies(true))
            .is_empty()
    );
    assert!(run.idled(Step::Lock).is_empty());
    assert!(run.idled(Step::DisplayOff).is_empty());

    let id = query_id(&run.send(Event::Cookies(false)));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
    run.lock_call();
}

#[test]
fn logind_idle_blocks_like_a_cookie() {
    let mut run = Run::started(false);
    run.send(Event::LogindIdle(true));
    assert!(run.idled(Step::Lock).is_empty());
    run.send(Event::Cookies(true));
    assert!(
        run.send(Event::Cookies(false))
            .is_empty()
    );
    let id = query_id(&run.send(Event::LogindIdle(false)));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
}

#[test]
fn a_busy_reason_that_ends_before_a_media_answer_still_skips() {
    let mut run = Run::started(false);
    let id = query_id(&run.idled(Step::Lock));
    run.send(Event::Cookies(true));
    assert!(
        run.send(Event::Media { id, playing: false })
            .is_empty()
    );
    let id = query_id(&run.send(Event::Cookies(false)));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
}

#[test]
fn no_rearm_after_a_short_inhibitor_between_timeouts() {
    let mut run = Run::started(false);
    for _ in 0..3 {
        assert!(
            run.send(Event::Cookies(true))
                .is_empty()
        );
        assert!(
            run.send(Event::Cookies(false))
                .is_empty()
        );
        assert!(
            run.send(Event::LogindIdle(true))
                .is_empty()
        );
        assert!(
            run.send(Event::LogindIdle(false))
                .is_empty()
        );
    }
    assert_eq!(run.generation(), 1);
    run.lock_call();
}

#[test]
fn only_a_skip_rearms_and_later_short_inhibitors_do_not() {
    let mut run = Run::started(false);
    run.send(Event::Cookies(true));
    run.idled(Step::Lock);
    let id = query_id(&run.send(Event::Cookies(false)));
    run.send(Event::Media { id, playing: false });
    assert_eq!(run.generation(), 2);

    for _ in 0..3 {
        assert!(
            run.send(Event::Cookies(true))
                .is_empty()
        );
        assert!(
            run.send(Event::Cookies(false))
                .is_empty()
        );
    }
    assert_eq!(run.generation(), 2);
}

#[test]
fn media_skips_poll_every_30_s_until_it_stops() {
    let mut run = Run::started(false);
    let id = query_id(&run.idled(Step::Lock));
    let (poll, after) = timer(&run.send(Event::Media { id, playing: true }));
    assert_eq!(after, MEDIA_POLL);

    let id = query_id(&run.send(Event::Timer { id: poll }));
    let (poll, _) = timer(&run.send(Event::Media { id, playing: true }));
    let id = query_id(&run.send(Event::Timer { id: poll }));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
    run.lock_call();
}

#[test]
fn a_poll_while_a_cookie_is_held_waits_for_the_cookie() {
    let mut run = Run::started(false);
    let id = query_id(&run.idled(Step::Lock));
    let (poll, _) = timer(&run.send(Event::Media { id, playing: true }));
    run.send(Event::Cookies(true));
    assert!(
        run.send(Event::Timer { id: poll })
            .is_empty()
    );
    let id = query_id(&run.send(Event::Cookies(false)));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
}

#[test]
fn a_cookie_end_while_media_plays_keeps_polling() {
    let mut run = Run::started(false);
    run.send(Event::Cookies(true));
    run.idled(Step::Lock);
    let id = query_id(&run.send(Event::Cookies(false)));
    let (poll, _) = timer(&run.send(Event::Media { id, playing: true }));
    let id = query_id(&run.send(Event::Timer { id: poll }));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
}

#[test]
fn input_cancels_a_pending_rearm() {
    let mut run = Run::started(false);
    let id = query_id(&run.idled(Step::Lock));
    let (poll, _) = timer(&run.send(Event::Media { id, playing: true }));
    assert!(run.resumed(Step::Lock).is_empty());
    assert!(
        run.send(Event::Timer { id: poll })
            .is_empty()
    );

    run.send(Event::Cookies(true));
    run.idled(Step::Lock);
    let id = query_id(&run.send(Event::Cookies(false)));
    run.resumed(Step::Lock);
    assert!(
        run.send(Event::Media { id, playing: false })
            .is_empty()
    );
    assert_eq!(run.generation(), 1);
}

#[test]
fn a_media_answer_after_input_is_dropped() {
    let mut run = Run::started(false);
    let id = query_id(&run.idled(Step::Lock));
    run.resumed(Step::Lock);
    assert!(
        run.send(Event::Media { id, playing: false })
            .is_empty()
    );
}

#[test]
fn the_lock_step_does_nothing_while_locked() {
    let mut run = Run::started(true);
    run.send(Event::Locked);
    assert!(run.idled(Step::Lock).is_empty());
    run.send(Event::Cookies(true));
    assert!(
        run.send(Event::Cookies(false))
            .is_empty()
    );
}

#[test]
fn a_failed_lock_retries_on_the_schedule() {
    let mut run = Run::started(false);
    let mut call = run.lock_call();
    let expected = [1, 2, 4, 8, 16, 30, 30, 30];
    for wait in expected {
        let (id, after) = timer(&run.send(Event::LockDone { id: call, ok: false }));
        assert_eq!(after, secs(wait));
        call = start_id(&run.send(Event::Timer { id }));
    }
    assert!(
        run.send(Event::LockDone { id: call, ok: true })
            .is_empty()
    );
}

#[test]
fn input_ends_the_lock_retries() {
    let mut run = Run::started(false);
    let call = run.lock_call();
    let (retry, _) = timer(&run.send(Event::LockDone { id: call, ok: false }));
    run.resumed(Step::Lock);
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );

    let call = run.lock_call();
    run.resumed(Step::Lock);
    assert!(
        run.send(Event::LockDone { id: call, ok: false })
            .is_empty()
    );
}

#[test]
fn the_lock_ends_the_retries() {
    let mut run = Run::started(false);
    let call = run.lock_call();
    let (retry, _) = timer(&run.send(Event::LockDone { id: call, ok: false }));
    let call = start_id(&run.send(Event::Timer { id: retry }));
    assert_eq!(
        run.send(Event::Locked),
        [Effect::ActiveChanged(true)]
    );
    assert!(
        run.send(Event::LockDone { id: call, ok: false })
            .is_empty()
    );
}

#[test]
fn the_retries_go_on_through_a_rearm_until_input() {
    let mut run = Run::started(false);
    let call = run.lock_call();
    let (retry, _) = timer(&run.send(Event::LockDone { id: call, ok: false }));
    run.send(Event::Cookies(true));
    run.idled(Step::DisplayOff);
    let id = query_id(&run.send(Event::Cookies(false)));
    run.send(Event::Media { id, playing: false });
    assert_eq!(run.generation(), 2);
    start_id(&run.send(Event::Timer { id: retry }));
}

#[test]
fn unlock_rearms_every_step() {
    let mut run = Run::started(false);
    run.send(Event::Locked);
    assert!(run.idled(Step::Lock).is_empty());
    let (_, call) = run.display_off();
    run.send(Event::DpmsDone { id: call, ok: true });
    let old = run.generation();

    let effects = run.send(Event::Unlocked);
    assert_eq!(
        effects,
        [Effect::ActiveChanged(false), Effect::Arm { generation: old + 1 }]
    );
    assert!(
        run.send(Event::Idled { generation: old, step: Step::Suspend })
            .is_empty()
    );
    run.lock_call();
}

#[test]
fn a_session_that_starts_locked_suspends_only_after_its_first_unlock() {
    for lock_before_sleep in [false, true] {
        let mut run = Run::new(lock_before_sleep);
        let (call, _) = dpms(&run.send(Event::Started { locked: true }));
        run.send(Event::DpmsDone { id: call, ok: true });
        assert!(run.due(Step::Suspend).is_empty());
        run.display_off();

        run.send(Event::Unlocked);
        run.send(Event::Locked);
        assert_eq!(run.due(Step::Suspend), [Effect::Suspend]);
    }
}

#[test]
fn locked_and_unlocked_change_the_state_once() {
    let mut run = Run::started(false);
    assert_eq!(
        run.send(Event::Locked),
        [Effect::ActiveChanged(true)]
    );
    assert!(run.send(Event::Locked).is_empty());
    assert!(run.machine.locked());
    assert_eq!(run.send(Event::Unlocked).len(), 2);
    assert!(run.send(Event::Unlocked).is_empty());
    assert!(!run.machine.locked());
}

#[test]
fn the_wake_watcher_survives_a_rearm() {
    let mut run = Run::started(false);
    let wake = run.display_is_off();

    run.send(Event::Cookies(true));
    run.idled(Step::Suspend);
    let id = query_id(&run.send(Event::Cookies(false)));
    assert_eq!(
        run.send(Event::Media { id, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
    woken(&run.send(Event::WakeResumed { id: wake }), wake);
}

#[test]
fn the_first_input_after_an_unlock_right_after_off_wakes_the_display() {
    let mut run = Run::started(false);
    run.send(Event::Locked);
    let (wake, call) = run.display_off();
    run.send(Event::DpmsDone { id: call, ok: true });
    assert_eq!(
        run.send(Event::Unlocked),
        [Effect::ActiveChanged(false), Effect::Arm { generation: 2 }]
    );
    assert!(
        run.send(Event::Idled { generation: 1, step: Step::DisplayOff })
            .is_empty()
    );
    woken(&run.send(Event::WakeResumed { id: wake }), wake);
}

#[test]
fn input_while_the_off_call_is_out_turns_the_display_on_after_it() {
    let mut run = Run::started(false);
    let (wake, call) = run.display_off();
    assert_eq!(
        run.send(Event::WakeResumed { id: wake }),
        [Effect::EndWake { id: wake }]
    );
    let (_, on) = dpms(&run.send(Event::DpmsDone { id: call, ok: true }));
    assert!(on);
}

#[test]
fn the_display_goes_off_only_once_the_watcher_idles() {
    let mut run = Run::started(false);
    let effects = run.due(Step::DisplayOff);
    let [Effect::WatchWake { id: wake }] = effects[..] else {
        panic!("unexpected {effects:?}");
    };
    let (_, on) = dpms(&run.send(Event::WakeIdled { id: wake }));
    assert!(!on);
    assert!(
        run.send(Event::WakeIdled { id: wake })
            .is_empty()
    );
}

#[test]
fn input_before_the_watcher_idles_cancels_the_blank() {
    let mut run = Run::started(false);
    let [Effect::WatchWake { id: wake }] = run.due(Step::DisplayOff)[..] else {
        panic!("expected the watcher");
    };
    assert_eq!(
        run.resumed(Step::DisplayOff),
        [Effect::EndWake { id: wake }]
    );
    assert!(
        run.send(Event::WakeIdled { id: wake })
            .is_empty()
    );

    let wake = run.display_is_off();
    assert!(run.resumed(Step::DisplayOff).is_empty());
    woken(&run.send(Event::WakeResumed { id: wake }), wake);
}

#[test]
fn a_rearm_before_the_watcher_idles_keeps_the_display_on() {
    let mut run = Run::started(false);
    run.send(Event::Locked);
    let [Effect::WatchWake { id: wake }] = run.due(Step::DisplayOff)[..] else {
        panic!("expected the watcher");
    };
    assert_eq!(
        run.send(Event::Unlocked),
        [Effect::ActiveChanged(false), Effect::EndWake { id: wake }, Effect::Arm { generation: 2 }]
    );
    assert!(
        run.send(Event::WakeIdled { id: wake })
            .is_empty()
    );
}

#[test]
fn a_failed_off_ends_the_watcher_and_turns_the_display_on() {
    let mut run = Run::started(false);
    let (wake, call) = run.display_off();
    woken(
        &run.send(Event::DpmsDone { id: call, ok: false }),
        wake,
    );
    assert!(
        run.send(Event::WakeResumed { id: wake })
            .is_empty()
    );
}

#[test]
fn the_display_step_does_not_stack_watchers() {
    let mut run = Run::started(false);
    run.display_is_off();
    run.send(Event::Cookies(true));
    run.idled(Step::Suspend);
    let id = query_id(&run.send(Event::Cookies(false)));
    run.send(Event::Media { id, playing: false });
    assert!(run.due(Step::DisplayOff).is_empty());
}

#[test]
fn every_resume_from_sleep_turns_the_display_on_and_rearms() {
    let mut run = Run::started(false);
    let effects = run.send(Event::PrepareForSleep(false));
    let (call, on) = dpms(&effects);
    assert!(on);
    assert_eq!(effects[1], Effect::Arm { generation: 2 });
    run.send(Event::DpmsDone { id: call, ok: true });

    let wake = run.display_is_off();
    let effects = run.send(Event::PrepareForSleep(false));
    let call = woken(&effects, wake);
    assert_eq!(effects[2], Effect::Arm { generation: 3 });
    run.send(Event::DpmsDone { id: call, ok: true });
    assert!(
        run.send(Event::WakeResumed { id: wake })
            .is_empty()
    );
    assert!(
        run.send(Event::Idled { generation: 2, step: Step::Suspend })
            .is_empty()
    );
    assert_eq!(run.due(Step::Suspend), [Effect::Suspend]);
}

#[test]
fn the_suspend_step_locks_first() {
    let mut run = Run::started(true);
    let effects = run.due(Step::Suspend);
    let call = start_id(&effects);
    assert!(!effects.contains(&Effect::Suspend));
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert_eq!(effects, [Effect::Suspend]);
    assert_eq!(run.held().len(), 1);
}

#[test]
fn the_suspend_step_suspends_when_the_lock_notify_reports_the_lock() {
    let mut run = Run::started(true);
    start_id(&run.due(Step::Suspend));
    let effects = run.send(Event::Locked);
    assert_eq!(effects.last(), Some(&Effect::Suspend));
}

#[test]
fn the_suspend_step_does_not_suspend_without_the_lock() {
    let mut run = Run::started(true);
    let call = start_id(&run.due(Step::Suspend));
    let effects = run.send(Event::LockDone { id: call, ok: false });
    assert!(!effects.contains(&Effect::Suspend));
    let (retry, _) = timer(&effects);
    let call = start_id(&run.send(Event::Timer { id: retry }));
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert!(!effects.contains(&Effect::Suspend));
}

#[test]
fn input_stops_a_suspend_that_waits_for_the_lock() {
    let mut run = Run::started(true);
    let call = start_id(&run.due(Step::Suspend));
    run.resumed(Step::Suspend);
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert!(!effects.contains(&Effect::Suspend));
}

#[test]
fn the_suspend_step_suspends_at_once_while_locked_or_without_lock_before_sleep() {
    let mut run = Run::started(true);
    run.send(Event::Locked);
    assert_eq!(run.due(Step::Suspend), [Effect::Suspend]);

    let mut run = Run::started(false);
    assert_eq!(run.due(Step::Suspend), [Effect::Suspend]);
}

#[test]
fn the_suspend_step_joins_a_lock_attempt_in_flight() {
    let mut run = Run::started(true);
    let call = run.lock_call();
    assert!(run.due(Step::Suspend).is_empty());
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert_eq!(effects.last(), Some(&Effect::Suspend));
}

#[test]
fn session_lock_locks_while_busy_with_the_lock_step_off() {
    let mut run = Run::started(false);
    run.send(Event::Cookies(true));
    run.send(Event::LogindIdle(true));
    let call = start_id(&run.send(Event::SessionLock));
    run.send(Event::Cookies(false));
    let (retry, _) = timer(&run.send(Event::LockDone { id: call, ok: false }));
    run.send(Event::Cookies(true));
    run.idled(Step::DisplayOff);
    run.resumed(Step::DisplayOff);
    start_id(&run.send(Event::Timer { id: retry }));
}

#[test]
fn session_lock_while_still_locked_and_session_unlock_do_nothing() {
    let mut run = Run::started(false);
    assert!(
        run.send(Event::SessionUnlock)
            .is_empty()
    );
    run.send(Event::Locked);
    let first = run.send(Event::SessionLock);
    let second = run.send(Event::SessionLock);
    assert_ne!(sync_id(&first), sync_id(&second));
    assert!(run.confirm(&first).is_empty());
    assert!(run.confirm(&second).is_empty());
    assert!(
        run.send(Event::SessionUnlock)
            .is_empty()
    );
    assert!(run.machine.locked());
}

#[test]
fn session_lock_during_an_unlock_locks_after_the_sync() {
    let mut run = Run::started(false);
    run.send(Event::Locked);
    let [Effect::Sync { id }] = run.send(Event::SessionLock)[..] else {
        panic!("expected a sync");
    };
    run.send(Event::Unlocked);
    start_id(&run.send(Event::Synced { id }));
    assert!(
        run.send(Event::Synced { id })
            .is_empty()
    );
}

#[test]
fn a_later_lock_request_waits_for_its_own_sync() {
    let mut run = Run::started(false);
    run.send(Event::Locked);
    let first = run.send(Event::SessionLock);
    let second = run.send(Event::SessionLock);
    assert!(run.confirm(&first).is_empty());
    run.send(Event::Unlocked);
    let call = start_id(&run.confirm(&second));
    run.send(Event::LockDone { id: call, ok: true });
    run.send(Event::Locked);
    assert!(run.machine.locked());
}

#[test]
fn a_request_joins_a_waiting_attempt_and_starts_at_once() {
    let mut run = Run::started(true);
    let call = run.lock_call();
    let (retry, _) = timer(&run.send(Event::LockDone { id: call, ok: false }));
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );
    run.resumed(Step::Lock);
    let (_, after) = timer(&run.send(Event::LockDone { id: call, ok: false }));
    assert_eq!(after, secs(2));
}

#[test]
fn ready_waits_for_the_first_inhibitor() {
    let mut run = Run::new(true);
    let effects = run.send(Event::Started { locked: false });
    let id = take_id(&effects);
    assert!(!effects.contains(&Effect::Ready));
    assert_eq!(
        run.send(Event::InhibitorDone { id, ok: true }),
        [Effect::Ready]
    );
    assert!(
        run.send(Event::Started { locked: false })
            .is_empty()
    );
}

#[test]
fn ready_comes_after_a_refused_first_delay_and_the_take_retries_at_1_2_4_then_30_s() {
    let mut run = Run::new(true);
    let mut id = take_id(&run.send(Event::Started { locked: false }));
    let effects = run.send(Event::InhibitorDone { id, ok: false });
    assert_eq!(effects.last(), Some(&Effect::Ready));
    let (mut retry, after) = timer(&effects);
    assert_eq!(after, secs(1));
    run.send(Event::Locked);
    assert!(
        !run.send(Event::Unlocked)
            .iter()
            .any(|e| matches!(e, Effect::TakeInhibitor { .. }))
    );
    for wait in [2, 4, 30, 30] {
        id = take_id(&run.send(Event::Timer { id: retry }));
        let (next, after) = timer(&run.send(Event::InhibitorDone { id, ok: false }));
        assert_eq!(after, secs(wait));
        retry = next;
    }
    id = take_id(&run.send(Event::Timer { id: retry }));
    assert!(
        run.send(Event::InhibitorDone { id, ok: true })
            .is_empty()
    );
    assert_eq!(run.held(), [id]);
}

#[test]
fn a_sleep_cancels_the_retry_and_the_resume_takes_at_once() {
    let mut run = Run::new(true);
    let id = take_id(&run.send(Event::Started { locked: false }));
    let (retry, _) = timer(&run.send(Event::InhibitorDone { id, ok: false }));
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );
    let new = take_id(&run.send(Event::PrepareForSleep(false)));
    run.send(Event::InhibitorDone { id: new, ok: true });
    assert!(
        run.send(Event::LockDone { id: call, ok: true })
            .is_empty()
    );
    assert_eq!(run.held(), [new]);
}

#[test]
fn the_delay_is_taken_at_start_even_while_locked_and_never_without_lock_before_sleep() {
    let mut run = Run::new(true);
    let effects = run.send(Event::Started { locked: true });
    take_id(&effects);
    assert!(!effects.contains(&Effect::Ready));
    assert!(run.machine.locked());

    let mut run = Run::new(false);
    let effects = run.send(Event::Started { locked: false });
    assert_eq!(effects[0], Effect::Arm { generation: 1 });
    assert_eq!(effects[2], Effect::Ready);
    run.send(Event::Locked);
    assert!(
        !run.send(Event::Unlocked)
            .iter()
            .any(|e| matches!(e, Effect::TakeInhibitor { .. }))
    );
    assert!(
        run.send(Event::PrepareForSleep(true))
            .is_empty()
    );
}

#[test]
fn the_standby_delay_is_held_across_idle_locks_and_unlocks() {
    let mut run = Run::started(true);
    let held = run.held();
    assert_eq!(held.len(), 1);
    let mut call = run.lock_call();
    for _ in 0..3 {
        let effects = run.send(Event::LockDone { id: call, ok: false });
        assert!(releases(&effects).is_empty());
        let (retry, _) = timer(&effects);
        call = start_id(&run.send(Event::Timer { id: retry }));
    }
    assert!(
        run.send(Event::LockDone { id: call, ok: true })
            .is_empty()
    );
    assert_eq!(
        run.send(Event::Locked),
        [Effect::ActiveChanged(true)]
    );
    let effects = run.send(Event::Unlocked);
    assert!(releases(&effects).is_empty());
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::TakeInhibitor { .. }))
    );
    assert_eq!(run.held(), held);
}

#[test]
fn a_suspend_right_after_an_unlock_is_covered() {
    let mut run = Run::started(true);
    let held = run.held();
    run.send(Event::Locked);
    run.send(Event::Unlocked);
    let effects = run.send(Event::PrepareForSleep(true));
    start_id(&effects);
    assert!(releases(&effects).is_empty());
    assert_eq!(run.held(), held);
    let effects = run.send(Event::Locked);
    assert!(releases(&effects).is_empty());
    assert_eq!(releases(&run.confirm(&effects)), held);
}

#[test]
fn a_sleep_keeps_the_delay_until_the_lock_is_confirmed() {
    let mut run = Run::started(true);
    let held = run.held();
    let effects = run.send(Event::PrepareForSleep(true));
    assert!(releases(&effects).is_empty());
    let mut call = start_id(&effects);
    for _ in 0..2 {
        let effects = run.send(Event::LockDone { id: call, ok: false });
        assert!(releases(&effects).is_empty());
        let (retry, _) = timer(&effects);
        call = start_id(&run.send(Event::Timer { id: retry }));
    }
    assert_eq!(run.held(), held);
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert!(releases(&effects).is_empty());
    assert_eq!(
        run.send(Event::Locked),
        [Effect::ActiveChanged(true)]
    );
    assert_eq!(releases(&run.confirm(&effects)), held);
    assert!(run.held().is_empty());
}

#[test]
fn a_sleep_while_known_locked_closes_the_delay_after_the_sync() {
    let mut run = Run::started(true);
    let held = run.held();
    run.send(Event::Locked);
    let effects = run.send(Event::PrepareForSleep(true));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::StartLock { .. }))
    );
    assert_eq!(releases(&run.confirm(&effects)), held);
    let effects = run.send(Event::PrepareForSleep(false));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::StartLock { .. }))
    );
    let new = take_id(&effects);
    run.send(Event::InhibitorDone { id: new, ok: true });
    assert_eq!(run.held(), [new]);
}

#[test]
fn a_sleep_while_known_locked_with_an_unlock_queued_locks_again() {
    let mut run = Run::started(true);
    let held = run.held();
    run.send(Event::Locked);
    let sync = run.send(Event::PrepareForSleep(true));
    let call = start_id(&run.send(Event::Unlocked));
    let effects = run.confirm(&sync);
    assert!(releases(&effects).is_empty());
    assert_eq!(run.held(), held);
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert_eq!(releases(&run.confirm(&effects)), held);
}

#[test]
fn a_start_success_with_an_unlock_queued_keeps_the_delay() {
    let mut run = Run::started(true);
    let held = run.held();
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let sync = run.send(Event::LockDone { id: call, ok: true });
    run.send(Event::Locked);
    let call = start_id(&run.send(Event::Unlocked));
    assert!(releases(&run.confirm(&sync)).is_empty());
    assert_eq!(run.held(), held);
    let effects = run.send(Event::Locked);
    assert_eq!(releases(&run.confirm(&effects)), held);
    assert!(
        run.send(Event::LockDone { id: call, ok: true })
            .is_empty()
    );
}

#[test]
fn a_relock_before_a_voided_sync_answers_sends_a_new_one() {
    let mut run = Run::started(true);
    let held = run.held();
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let old = run.send(Event::LockDone { id: call, ok: true });
    run.send(Event::Locked);
    run.send(Event::Unlocked);
    let new = run.send(Event::Locked);
    assert_ne!(sync_id(&old), sync_id(&new));
    assert!(releases(&run.confirm(&old)).is_empty());
    assert_eq!(releases(&run.confirm(&new)), held);
}

#[test]
fn a_sleep_delay_that_arrives_after_the_confirmed_proof_waits_for_a_new_sync() {
    let mut run = Run::new(true);
    let id = take_id(&run.send(Event::Started { locked: false }));
    start_id(&run.send(Event::PrepareForSleep(true)));
    let effects = run.send(Event::Locked);
    assert!(releases(&run.confirm(&effects)).is_empty());
    let effects = run.send(Event::InhibitorDone { id, ok: true });
    assert!(releases(&effects).is_empty());
    assert_eq!(run.held(), [id]);
    assert_eq!(releases(&run.confirm(&effects)), [id]);
}

#[test]
fn a_delay_that_lands_while_a_sync_is_out_waits_for_a_new_one() {
    let mut run = Run::new(true);
    let id = take_id(&run.send(Event::Started { locked: false }));
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let old = run.send(Event::LockDone { id: call, ok: true });
    let new = run.send(Event::InhibitorDone { id, ok: true });
    assert_ne!(sync_id(&old), sync_id(&new));
    assert!(releases(&run.confirm(&old)).is_empty());
    assert_eq!(run.held(), [id]);
    assert_eq!(releases(&run.confirm(&new)), [id]);
}

#[test]
fn a_delay_that_lands_after_an_unlock_waits_for_the_relock() {
    let mut run = Run::new(true);
    let id = take_id(&run.send(Event::Started { locked: false }));
    start_id(&run.send(Event::PrepareForSleep(true)));
    let effects = run.send(Event::Locked);
    assert!(releases(&run.confirm(&effects)).is_empty());
    let call = start_id(&run.send(Event::Unlocked));
    let effects = run.send(Event::InhibitorDone { id, ok: true });
    assert!(releases(&effects).is_empty());
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Sync { .. }))
    );
    assert_eq!(run.held(), [id]);
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert!(releases(&effects).is_empty());
    assert_eq!(run.held(), [id]);
    assert_eq!(releases(&run.confirm(&effects)), [id]);
}

#[test]
fn a_start_sent_before_an_unlock_proves_nothing() {
    let mut run = Run::new(true);
    let old = start_id(&run.send(Event::SessionLock));
    let id = take_id(&run.send(Event::Started { locked: true }));
    assert_eq!(
        run.send(Event::InhibitorDone { id, ok: true }),
        [Effect::Ready]
    );
    let stale = run.send(Event::PrepareForSleep(true));
    assert!(
        !run.send(Event::Unlocked)
            .iter()
            .any(|e| matches!(e, Effect::StartLock { .. }))
    );
    let effects = run.send(Event::LockDone { id: old, ok: true });
    let call = start_id(&effects);
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Sync { .. }))
    );
    assert!(releases(&run.confirm(&stale)).is_empty());
    assert_eq!(run.held(), [id]);
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert_eq!(releases(&run.confirm(&effects)), [id]);
}

#[test]
fn a_sleep_that_beat_the_lock_keeps_its_delay_as_the_standby() {
    let mut run = Run::started(true);
    let held = run.held();
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let effects = run.send(Event::PrepareForSleep(false));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::TakeInhibitor { .. }))
    );
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert!(effects.is_empty());
    assert!(releases(&run.send(Event::Locked)).is_empty());
    assert_eq!(run.held(), held);
    run.send(Event::Unlocked);
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let effects = run.send(Event::LockDone { id: call, ok: true });
    assert_eq!(releases(&run.confirm(&effects)), held);
}

#[test]
fn a_sync_that_answers_after_the_resume_closes_nothing() {
    let mut run = Run::started(true);
    let held = run.held();
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let sync = run.send(Event::LockDone { id: call, ok: true });
    run.send(Event::PrepareForSleep(false));
    assert!(run.confirm(&sync).is_empty());
    assert_eq!(run.held(), held);
}

#[test]
fn never_two_and_never_none_across_sleeps_that_beat_the_lock() {
    let mut run = Run::started(true);
    let check = |run: &mut Run, event: Event| {
        let effects = run.send(event);
        assert!(
            run.held().len() <= 1,
            "{:?} after {event:?}",
            run.held()
        );
        effects
    };
    let held = run.held();
    let call = start_id(&check(&mut run, Event::PrepareForSleep(true)));
    check(&mut run, Event::PrepareForSleep(false));
    check(&mut run, Event::PrepareForSleep(true));
    check(&mut run, Event::PrepareForSleep(false));
    let sync = check(&mut run, Event::LockDone { id: call, ok: true });
    assert!(
        !sync
            .iter()
            .any(|e| matches!(e, Effect::Sync { .. }))
    );
    assert_eq!(run.held(), held);
}

#[test]
fn a_refused_take_after_a_resume_never_drops_a_held_delay() {
    let mut run = Run::started(true);
    let held = run.held();
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let effects = run.send(Event::PrepareForSleep(false));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::TakeInhibitor { .. }))
    );
    assert_eq!(run.held(), held);

    run.send(Event::PrepareForSleep(true));
    let effects = run.send(Event::LockDone { id: call, ok: true });
    run.confirm(&effects);
    let id = take_id(&run.send(Event::PrepareForSleep(false)));
    let (retry, after) = timer(&run.send(Event::InhibitorDone { id, ok: false }));
    assert_eq!(after, secs(1));
    let id = take_id(&run.send(Event::Timer { id: retry }));
    run.send(Event::InhibitorDone { id, ok: true });
    assert_eq!(run.held(), [id]);
}

#[test]
fn a_take_still_out_at_the_resume_becomes_the_standby() {
    let mut run = Run::new(true);
    let id = take_id(&run.send(Event::Started { locked: false }));
    start_id(&run.send(Event::PrepareForSleep(true)));
    assert!(
        !run.send(Event::PrepareForSleep(false))
            .iter()
            .any(|e| matches!(e, Effect::TakeInhibitor { .. }))
    );
    run.send(Event::InhibitorDone { id, ok: true });
    assert_eq!(run.held(), [id]);
}

#[test]
fn a_resume_without_the_lock_notify_locks_and_takes_a_new_delay() {
    let mut run = Run::started(true);
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    let effects = run.send(Event::LockDone { id: call, ok: true });
    run.confirm(&effects);
    assert!(run.held().is_empty());

    let effects = run.send(Event::PrepareForSleep(false));
    let call = start_id(&effects);
    let new = take_id(&effects);
    run.send(Event::InhibitorDone { id: new, ok: true });
    assert!(
        run.send(Event::LockDone { id: call, ok: true })
            .is_empty()
    );
    assert_eq!(run.held(), [new]);
}

#[test]
fn a_late_lock_result_after_an_unlock_is_dropped() {
    let mut run = Run::started(true);
    let held = run.held();
    let call = run.lock_call();
    run.send(Event::Locked);
    run.send(Event::Unlocked);
    assert!(
        run.send(Event::LockDone { id: call, ok: true })
            .is_empty()
    );
    assert_eq!(run.held(), held);
}

#[test]
fn a_start_from_before_an_unlock_outside_a_sleep_locks_nothing_again() {
    let mut run = Run::new(true);
    let old = start_id(&run.send(Event::SessionLock));
    let id = take_id(&run.send(Event::Started { locked: true }));
    run.send(Event::InhibitorDone { id, ok: true });
    run.send(Event::Unlocked);
    assert!(
        run.send(Event::LockDone { id: old, ok: true })
            .is_empty()
    );
    assert_eq!(run.held(), [id]);
}

#[test]
fn a_sleep_at_startup_holds_ready_until_the_take_after_the_resume() {
    let mut run = Run::new(true);
    run.send(Event::PrepareForSleep(true));
    let effects = run.send(Event::Started { locked: false });
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::TakeInhibitor { .. } | Effect::Ready))
    );
    let id = take_id(&run.send(Event::PrepareForSleep(false)));
    assert_eq!(
        run.send(Event::InhibitorDone { id, ok: true }),
        [Effect::Ready]
    );
}

#[test]
fn a_first_take_that_lands_during_a_sleep_holds_ready_until_the_resume() {
    let mut run = Run::new(true);
    let id = take_id(&run.send(Event::Started { locked: false }));
    let call = start_id(&run.send(Event::PrepareForSleep(true)));
    assert!(
        !run.send(Event::InhibitorDone { id, ok: true })
            .contains(&Effect::Ready)
    );
    let effects = run.send(Event::LockDone { id: call, ok: true });
    run.confirm(&effects);
    let id = take_id(&run.send(Event::PrepareForSleep(false)));
    assert_eq!(
        run.send(Event::InhibitorDone { id, ok: true }),
        [Effect::Ready]
    );
}

#[test]
fn startup_after_a_resume_uses_the_dpms_gate_and_waits_for_the_take() {
    let mut run = Run::new(true);
    let effects = run.send(Event::PrepareForSleep(false));
    let (on, _) = dpms(&effects);
    let id = take_id(&effects);
    let effects = run.send(Event::Started { locked: false });
    assert!(!effects.iter().any(|e| matches!(
        e,
        Effect::Dpms { .. } | Effect::TakeInhibitor { .. }
    )));
    assert!(!effects.contains(&Effect::Ready));
    assert_eq!(
        run.send(Event::InhibitorDone { id, ok: true }),
        [Effect::Ready]
    );
    assert!(
        run.send(Event::DpmsDone { id: on, ok: true })
            .is_empty()
    );
}

#[test]
fn late_results_from_an_old_cycle_are_dropped() {
    let mut run = Run::started(false);
    let id = query_id(&run.idled(Step::Lock));
    run.resumed(Step::Lock);
    assert!(
        run.send(Event::Media { id, playing: false })
            .is_empty()
    );

    let (wake, call) = run.display_off();
    run.send(Event::DpmsDone { id: call, ok: false });
    assert!(
        run.send(Event::DpmsDone { id: call, ok: true })
            .is_empty()
    );
    assert!(
        run.send(Event::WakeIdled { id: wake })
            .is_empty()
    );
    assert!(
        run.send(Event::Timer { id: 9999 })
            .is_empty()
    );
    assert!(
        run.send(Event::LockDone { id: 9999, ok: true })
            .is_empty()
    );
    assert!(
        run.send(Event::InhibitorDone { id: 9999, ok: false })
            .is_empty()
    );
}

#[test]
fn the_retry_schedule_is_long_enough_for_the_start_limit() {
    // deskshell-lock.service allows 5 starts in 10 s.
    let mut starts = vec![Duration::ZERO];
    for failures in 0..10 {
        let last = *starts.last().unwrap();
        starts.push(last + retry_delay(failures));
    }
    for window in starts.windows(5) {
        assert!(window[4] - window[0] >= secs(10), "{window:?}");
    }
}

#[test]
fn a_rearm_cancels_a_suspend_that_waits_for_the_lock() {
    let mut run = Run::started(true);
    run.send(Event::Cookies(true));
    run.idled(Step::Lock);
    let rearm = query_id(&run.send(Event::Cookies(false)));
    let call = start_id(&run.due(Step::Suspend));
    assert_eq!(
        run.send(Event::Media { id: rearm, playing: false }),
        [Effect::Arm { generation: 2 }]
    );
    assert!(
        !run.send(Event::LockDone { id: call, ok: true })
            .contains(&Effect::Suspend)
    );
    assert!(
        !run.send(Event::Locked)
            .contains(&Effect::Suspend)
    );
}

#[test]
fn started_turns_the_display_on_once() {
    let mut run = Run::new(false);
    let (call, on) = dpms(&run.send(Event::Started { locked: false }));
    assert!(on);
    assert!(
        run.send(Event::Started { locked: false })
            .is_empty()
    );
    assert!(
        run.send(Event::DpmsDone { id: call, ok: true })
            .is_empty()
    );
}

#[test]
fn an_off_never_lands_after_an_on() {
    let mut run = Run::started(false);
    let (wake, call) = run.display_off();
    let effects = run.send(Event::PrepareForSleep(false));
    assert_eq!(effects[0], Effect::EndWake { id: wake });
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Dpms { .. }))
    );
    let (on, wanted_on) = dpms(&run.send(Event::DpmsDone { id: call, ok: true }));
    assert!(wanted_on);
    assert!(
        run.send(Event::DpmsDone { id: on, ok: true })
            .is_empty()
    );
}

#[test]
fn the_latest_wanted_state_wins() {
    let mut run = Run::started(false);
    let effects = run.send(Event::PrepareForSleep(false));
    let (on, _) = dpms(&effects);
    let effects = run.due(Step::DisplayOff);
    let [Effect::WatchWake { id: wake }] = effects[..] else {
        panic!("unexpected {effects:?}");
    };
    assert!(
        run.send(Event::WakeIdled { id: wake })
            .is_empty()
    );
    let (off, wanted_on) = dpms(&run.send(Event::DpmsDone { id: on, ok: true }));
    assert!(!wanted_on);
    assert!(
        run.send(Event::DpmsDone { id: off, ok: true })
            .is_empty()
    );
}

#[test]
fn a_failed_on_retries_at_1_2_4_then_every_30_s() {
    let mut run = Run::new(false);
    let (mut call, _) = dpms(&run.send(Event::Started { locked: false }));
    for wait in [1, 2, 4, 30, 30] {
        let (retry, after) = timer(&run.send(Event::DpmsDone { id: call, ok: false }));
        assert_eq!(after, secs(wait));
        let (next, on) = dpms(&run.send(Event::Timer { id: retry }));
        assert!(on);
        call = next;
    }
    let effects = run.send(Event::DpmsDone { id: call, ok: true });
    assert!(
        matches!(effects[..], [Effect::EndWake { .. }]),
        "{effects:?}"
    );
    let wake = run.display_is_off();
    let (call, _) = dpms(&run.send(Event::WakeResumed { id: wake }));
    let (_, after) = timer(&run.send(Event::DpmsDone { id: call, ok: false }));
    assert_eq!(after, secs(1));
}

#[test]
fn the_on_retries_stop_once_the_display_should_be_off() {
    let mut run = Run::started(false);
    let effects = run.send(Event::PrepareForSleep(false));
    let (call, _) = dpms(&effects);
    let effects = run.send(Event::DpmsDone { id: call, ok: false });
    let (retry, _) = timer(&effects);
    let waking = woke_watcher(&effects);
    let effects = run.due(Step::DisplayOff);
    let [Effect::EndWake { id }, Effect::WatchWake { id: wake }] = effects[..] else {
        panic!("unexpected {effects:?}");
    };
    assert_eq!(id, waking);
    let (off, on) = dpms(&run.send(Event::WakeIdled { id: wake }));
    assert!(!on);
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );
    assert!(
        run.send(Event::DpmsDone { id: off, ok: true })
            .is_empty()
    );
}

#[test]
fn input_sends_a_failed_on_again_at_once() {
    let mut run = Run::started(false);
    let effects = run.send(Event::PrepareForSleep(false));
    let (call, _) = dpms(&effects);
    let (retry, _) = timer(&run.send(Event::DpmsDone { id: call, ok: false }));
    run.idled(Step::Lock);
    let (_, on) = dpms(&run.resumed(Step::Lock));
    assert!(on);
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );
}

#[test]
fn hurried_resends_keep_the_retry_schedule() {
    let mut run = Run::started(false);
    let wake = run.display_is_off();
    let call = woken(&run.send(Event::WakeResumed { id: wake }), wake);
    let effects = run.send(Event::DpmsDone { id: call, ok: false });
    let (retry, _) = timer(&effects);
    let watcher = woke_watcher(&effects);
    run.send(Event::WakeIdled { id: watcher });
    let (hurried, _) = dpms(&run.send(Event::WakeResumed { id: watcher }));
    assert!(
        run.send(Event::DpmsDone { id: hurried, ok: false })
            .is_empty()
    );
    run.send(Event::WakeIdled { id: watcher });
    assert!(
        run.send(Event::WakeResumed { id: watcher })
            .is_empty()
    );
    run.idled(Step::Lock);
    assert!(run.resumed(Step::Lock).is_empty());
    let (call, _) = dpms(&run.send(Event::Timer { id: retry }));
    let (_, after) = timer(&run.send(Event::DpmsDone { id: call, ok: false }));
    assert_eq!(after, secs(2));
}

#[test]
fn a_hurried_on_that_works_ends_the_retry() {
    let mut run = Run::started(false);
    let wake = run.display_is_off();
    let call = woken(&run.send(Event::WakeResumed { id: wake }), wake);
    let effects = run.send(Event::DpmsDone { id: call, ok: false });
    let (retry, _) = timer(&effects);
    let watcher = woke_watcher(&effects);
    run.send(Event::WakeIdled { id: watcher });
    let (hurried, _) = dpms(&run.send(Event::WakeResumed { id: watcher }));
    assert_eq!(
        run.send(Event::DpmsDone { id: hurried, ok: true }),
        [Effect::EndWake { id: watcher }]
    );
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );
}

#[test]
fn a_failed_wake_keeps_watching_input_until_on_works() {
    let mut run = Run::started(false);
    let wake = run.display_is_off();
    let mut call = woken(&run.send(Event::WakeResumed { id: wake }), wake);
    let effects = run.send(Event::DpmsDone { id: call, ok: false });
    let (retry, _) = timer(&effects);
    let watcher = woke_watcher(&effects);
    assert!(
        run.send(Event::WakeIdled { id: watcher })
            .is_empty()
    );
    let (next, on) = dpms(&run.send(Event::WakeResumed { id: watcher }));
    assert!(on);
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );
    call = next;
    let (retry, after) = timer(&run.send(Event::DpmsDone { id: call, ok: false }));
    assert_eq!(after, secs(2));
    run.send(Event::WakeIdled { id: watcher });
    let (call, _) = dpms(&run.send(Event::WakeResumed { id: watcher }));
    assert!(
        run.send(Event::Timer { id: retry })
            .is_empty()
    );
    assert_eq!(
        run.send(Event::DpmsDone { id: call, ok: true }),
        [Effect::EndWake { id: watcher }]
    );
}
