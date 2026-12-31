# Idle

`deskshell-idle` locks the session, turns the display off and suspends the PC when nobody uses it. It also makes a sleep wait until the session is locked. It is its own process, so a shell restart does not change its timers.

Describes v0.8.0. The code is in `crates/deskshell-idle`, `packaging/logind`. [All pages](README.md)

## What runs where

![In deskshell-idle, a Wayland thread sets timers in Hyprland and gets idle, input and lock events. It passes them to the event loop, which makes every decision. The event loop turns the display on or off through Hyprland, asks systemd to start the lock, and holds a sleep delay at logind. Apps tell it not to go idle, and it asks media players if they play.](img/idle.svg)

The event loop takes one event at a time, in order. Work that can be slow, such as starting the lock, runs beside it and reports back, so the loop never waits for it.

## The steps

Hyprland counts the time without input for each step. The times are in `~/.config/deskshell/idle.toml`, and 0 turns a step off. [`Config`]

| Step | Default | What it does | When it does nothing |
| --- | --- | --- | --- |
| Lock | 10 min | Starts the lock unit. If that fails, it tries again after 1, 2, 4, 8 and 16 s, then every 30 s, until the session is locked or there is input. | Busy, or already locked |
| Display off | 11 min | Turns all displays off through Hyprland | Busy |
| Suspend | 30 min | Locks if the session is not locked, and suspends when the lock is up. Input in between stops it. | Busy, or the session was locked when `deskshell-idle` started and nobody has unlocked it yet |

Each step runs once and then waits for input. All steps start to count again from zero after an unlock and after a sleep. [`due`] [`run`] [`LOCK_RETRIES`]

A `loginctl lock-session` locks too, also while busy. `loginctl unlock-session` does nothing. [`session_lock`]

## What counts as busy

| Reason | How it is seen | Code |
| --- | --- | --- |
| A window or layer with a Wayland idle inhibitor. Keep awake in deskshell is one. | Hyprland does not let the timers run out. `deskshell-idle` sees nothing. | [`Command::Arm`] |
| An app called `Inhibit` on `org.freedesktop.ScreenSaver` | Counted from the call until `UnInhibit`, or until the app leaves the bus | [`ScreenSaver::handle`] |
| A program holds a logind `idle` block, for example `systemd-inhibit --what=idle` | Read at start and on each change | [`blocks_idle`] |
| Any media player is playing | All players are asked at the moment a step is due | [`playing`] |

For the last three, a step that is due while busy is skipped. When the last reason ends without input in between, all steps count their full time again from that moment. Without a skipped step, the end of a reason changes nothing. For media, the players are asked again every 30 s while a skipped step waits. [`skip`] [`rearm_check`]

For example, music plays when the lock is due at minute 10, and stops at minute 12. The session then locks at minute 22.

These rules are the same while the session is locked. Music that plays keeps the display on then too.

### The ScreenSaver server

`deskshell-idle` owns the name `org.freedesktop.ScreenSaver` on the session bus. Each `Inhibit` gives the app a number, the cookie, that is never used twice. Only the app that got the cookie can release it. One app can hold 64 cookies, all apps together 1024. `GetActive` tells if the session is locked. [`PER_CLIENT`] [`Cookies::remove`]

## Display off and on

The first key or mouse move after the display goes off must turn it on again. So a second watcher is made first, with a time of 1 ms, and the display goes off only when this watcher says that there is no input. [`display_off`] [`WAKE_TIMEOUT_MS`]

| On | Off | Waking |
| --- | --- | --- |
| The normal state. The step is due and the watcher is made. | Hyprland is asked to turn the displays off. | Only if “on” fails. It is sent again after 1, 2 and 4 s, then every 30 s. |
| Goes on when the watcher reports no input. | Ends at the first input, or after a sleep. | Input sends it again at once. |

One call to Hyprland runs at a time. If the wanted state changes during a call, the new state is sent after it, so a late “off” never comes after an “on”. [`dpms_done`]

## Lock before sleep

`deskshell-idle` always holds a sleep delay at logind. With it, any sleep first waits for the lock, whoever asked for it. The package sets the longest wait to 10 s. [`logind/deskshell.conf`]

1. logind says that a sleep is coming. If the session is not locked, the lock is started, and started again if that fails. [`before_sleep`]
2. When the lock is up, Hyprland gets a question that it answers after all earlier events. If an unlock was on its way, it arrives before the answer, and the lock is started again. [`sleep_proof`]
3. With the answer, the lock is sure. The delay is released and the PC sleeps. [`synced`]
4. After the sleep the display is turned on, a new delay is taken, and the lock is started if the session is not locked. [`after_sleep`]

`lock_before_sleep = false` turns all of this off. Then the suspend step does not lock either.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The lock does not come up at the suspend step | The PC does not suspend. The lock is tried again as at the lock step. | The PC stays on |
| The display does not turn off | It is turned on again, so it is never in an unknown state. | The display stays on |
| logind refuses the suspend | It is not tried again before the next idle time. | The PC stays on |
| logind refuses the sleep delay | The steps still work. The delay is asked again after 1, 2 and 4 s, then every 30 s. | A warning in the journal |
| A media player does not answer in 1 s | It counts as not playing. | Nothing |
| The logind idle block cannot be read in 2 s | It counts as no block, and is read again after 5 s. | A warning in the journal |
| Another program owns the ScreenSaver name | `deskshell-idle` waits and takes the name when that program leaves. Until then it does not see apps that call `Inhibit`. | A video can be interrupted by the lock |
| The connection to Hyprland or to a bus is lost | The process ends and systemd starts it again after 1 s. The steps count from zero, and the cookies of apps are gone. | Nothing |
| The Wayland thread or the event loop hangs | The signs of life to systemd stop. After 10 s systemd starts the process again. | Nothing |
| A value in `idle.toml` is wrong | That value keeps its default. If the file cannot be read at all, every value does. | A warning in the journal |

[`Config`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/config.rs#L22 "Self { lock: 600"
[`due`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L400 "fn due(&mut self, step: Step"
[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L505 "fn run(&mut self, step: Step"
[`LOCK_RETRIES`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L10 "pub const LOCK_RETRIES"
[`session_lock`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L824 "fn session_lock("
[`Command::Arm`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/wayland.rs#L285 "let notification = self.notifier.get_idle_notification("
[`ScreenSaver::handle`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/screensaver.rs#L274 "pub fn handle(&mut self, input: Input)"
[`blocks_idle`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/logind.rs#L76 "pub fn blocks_idle("
[`playing`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/media.rs#L20 "pub async fn playing("
[`skip`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L415 "fn skip(&mut self"
[`rearm_check`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L469 "fn rearm_check("
[`PER_CLIENT`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/screensaver.rs#L18 "pub const PER_CLIENT"
[`Cookies::remove`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/screensaver.rs#L164 "return Err(\"cookie of another client\")"
[`display_off`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L667 "fn display_off("
[`WAKE_TIMEOUT_MS`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/wayland.rs#L32 "pub const WAKE_TIMEOUT_MS"
[`dpms_done`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L738 "fn dpms_done("
[`logind/deskshell.conf`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/packaging/logind/deskshell.conf#L3 "InhibitDelayMaxSec=10s"
[`before_sleep`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L890 "fn before_sleep("
[`sleep_proof`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L876 "fn sleep_proof("
[`synced`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L836 "fn synced(&mut self"
[`after_sleep`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/machine.rs#L906 "fn after_sleep("
