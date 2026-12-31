# Lock screen

The lock screen is a process of its own. It asks Hyprland for the session lock, draws on every monitor, and gives the lock back only after PAM accepts the PIN and the key touch. If it crashes, the session stays locked and systemd starts a new one.

Describes v0.8.0. The code is in `crates/deskshell-lock`, `crates/ui/src/lock`, `packaging/systemd/deskshell-lock.service`. [All pages](README.md)

## What runs where

![The command deskshell lock asks systemd to start the lock unit. systemd starts the lock process, which tells it when the session is locked and when it stops. Inside the process, the UI loop shows one lock surface per monitor in Hyprland and gets keys back. A display thread tells it whether a monitor is on. One attempt task per PIN talks to a deskshell-pam process, which runs PAM. A curtain thread draws the fade of the unlock in Hyprland. The shell only answers how many notifications are unread.](img/lock.svg)

Hyprland holds the lock, not this process, so a crash here does not unlock the session. The shell is not needed to lock or to unlock.

## From request to locked

A request comes from `deskshell lock`, from `deskshell ipc lock lock`, from the idle process, or from a [session that starts locked](session.md). All of them take the same path.

|  | Step | Detail | Code |
| --- | --- | --- | --- |
| 1 | The caller asks systemd to start `deskshell-lock.service` and waits | 20 s at most. If the unit already runs, nothing starts and the answer comes at once. | [`lock`]<br>[`idle lock`] |
| 2 | The new process asks Hyprland for the lock and makes one surface for each monitor | A monitor that comes later gets a surface too. When one leaves, its surface goes. | [`Request::Lock`]<br>[`NewDisplay`] |
| 3 | Hyprland confirms the lock | Only now the process tells systemd that it is ready, and the caller gets its answer. | [`shell_event`] |
| 4 | The wallpaper and the avatar load | The PIN field works before they are there. Until then the background is plain. | [`load_wallpaper`] |

So a lock command that ends without an error means that the session is locked. If Hyprland does not confirm in 15 s, systemd ends this start and the command fails.

## On the screen

Every monitor shows the same view. Only one number in it comes from the shell.

| What shows | Where it comes from | When it is read |
| --- | --- | --- |
| Wallpaper | `~/.config/deskshell/wallpaper.png`, blurred. The finished picture is kept in `~/.cache/deskshell`. [`prepare`] | Once per lock, and again when the size of the largest monitor changes |
| PIN field, touch prompt, result of the last try | The PIN flow, see [PIN and key check](unlock.md) | On each change |
| Whether a key is plugged in | The kernel's list of input devices [`key_presence`] | Every 2 s, or every 0.5 s while there is none. Not during a try. |
| Failed tries and the time until a lockout ends | The files of `pam_faillock` [`faillock`] | Every 2 s, and after each failed try |
| Unread notifications | The shell's socket [`ask_count`] | Every 10 s. Hidden when the shell gives no answer in 0.3 s. |
| A warning when the keyboard layout is not English | Hyprland's events | On each change |

There are also buttons for sleep, restart and power off, which run `systemctl`.

### Dark screens

A key that is meant to wake a dark screen must not end up in the PIN. So the lock follows the power state of the monitors. The rule below is for an empty field. Once the PIN has begun, every character counts. [`follow`] [`only_wakes`]

| Off | Waking | On |
| --- | --- | --- |
| Only a digit types. A PIN that was half typed before the screen went dark is cleared. | Every key types, except Space. | Every key types. |
| All monitors are off, or none was there for 2 s. Also the first 0.5 s after they turn on. | The next 2.5 s. The picture may not be visible yet. | Also when the power state cannot be read. |

A half typed PIN is also cleared 60 s after the last key press. [`stale_pin`] A held key types once, only Backspace repeats.

### Keyboard layout

If the layout is not English when the lock starts, the lock switches to the first layout. After the unlock it switches to the second one, with three tries. A small file in the runtime folder remembers the switch until it is undone, so the next lock can finish a switch back that was missed. [`restore`]

## The unlock

Pressing Enter starts one try. How the PIN and the key are checked is on [its own page](unlock.md). This is what the lock does around it.

|  | Step | Detail | Code |
| --- | --- | --- | --- |
| 1 | PAM starts, and an empty layer goes up under the lock on each monitor | It is there early so that it is ready for the fade. A failed try removes it. | [`Curtain::hang`] |
| 2 | PAM reports success, and its process ends with status 0 | Both are needed. Only this step makes the value that the unlock asks for. | [`Driver::finished`] |
| 3 | The empty layer gets a picture of the lock screen | 150 ms at most. If it is not ready by then, there is no fade. | [`leave`] |
| 4 | The lock tells systemd that it stops, and waits until systemd has taken note | 1 s at most. Without this answer it does not unlock. | [`stop_with`] |
| 5 | The lock is given back to Hyprland | The windows are there at once, under the picture. | [`Message::Unlocked`] |
| 6 | The picture fades out, the keyboard layout goes back, the process ends | The fade takes 220 ms at normal speed. With motion turned off there is none. | [`fade`] |

Step 4 keeps systemd and the screen in agreement. Without it, a new lock request right after an unlock could find the unit still active and do nothing.

Hyprland tells the shell when the lock begins and ends. The shell uses this for its own prompts. One that was opened before the lock waits, and takes keys again after the unlock. See [Admin prompts](polkit.md). [`LockChanged`]

## Every way out

Only status 0 comes from an unlock. After most others systemd starts a new lock after 100 ms, which takes over the locked session. For that, Hyprland needs its option `misc:allow_session_lock_restore`.

| Status | Why | New lock |
| --- | --- | --- |
| 0 | A confirmed success, the session is unlocked | No |
| 1 | It could not start, for example without a Wayland display | Yes |
| 2 | It was called with arguments | No |
| 3 | Hyprland refused the lock | Yes |
| 4 | Hyprland ended the lock itself | No, a new one would undo that |
| 5 | PAM reported success but the check after it did not agree, or the UI loop ended without an unlock | Yes |
| 6 | systemd did not answer in step 4 of the unlock | Yes |
| Crash or signal | A panic ends the process at once and never unwinds into an unlock | Yes, unless systemd itself stopped the unit |

The statuses are in [`exit`], the restart rules in [`deskshell-lock.service`]. After 5 starts in 10 s systemd gives up.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The lock crashes | The session stays locked. A new lock starts after 100 ms. | Hyprland's own screen for a dead lock app for a moment, then the lock with an empty field |
| It crashes 5 times in 10 s | systemd stops trying. The session stays locked. The comment in the unit file has the commands to recover from a text console. | Hyprland's screen for a dead lock app |
| The lock does not come up | The lock command and the IPC call fail with the reason. systemd tries again, up to 5 times in 10 s. | The error on the command line, a warning in the journal |
| The shell is down | Lock and unlock work as always. | No number of unread notifications |
| `deskshell-pam` is missing | Every try fails at once. | The message for a wrong try, an error in the journal |
| The wallpaper is missing or cannot be read | The background stays plain. If building it made the lock crash, the next lock skips that picture. | A plain background |
| Hyprland does not tell the power state of the monitors | They count as on, so every key types. | Nothing |
| The layout cannot be switched back | The marker file stays, and the next lock tries again. | The first layout stays active |
| The fade cannot be drawn | The unlock goes on without it. | The desktop appears at once |

[`lock`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/unit_cmd.rs#L20 "pub fn lock(args: &[OsString])"
[`idle lock`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-idle/src/actions.rs#L24 "pub async fn lock(systemd"
[`Request::Lock`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/vendor/exwlshellev/src/lib.rs#L3576 "let l_lock = lock_manager.lock(&qh, ());"
[`NewDisplay`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/vendor/exwlshellev/src/lib.rs#L3316 "if let LockLifecycle::Pending { lock, .. }"
[`shell_event`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/app.rs#L437 "match notify::ready() {"
[`load_wallpaper`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/app.rs#L442 "return Task::batch([self.load_wallpaper()"
[`prepare`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/wallpaper.rs#L221 "pub fn prepare(source: &Path"
[`key_presence`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/polls.rs#L87 "pub fn key_presence(_: &())"
[`faillock`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/polls.rs#L110 "pub fn faillock(source: &Faillock)"
[`ask_count`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/polls.rs#L179 "fn ask_count() -> Option<u32> {"
[`follow`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/display.rs#L47 "fn follow(receiver"
[`only_wakes`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/flow.rs#L208 "fn only_wakes(&self, c: char)"
[`stale_pin`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/polls.rs#L151 "pub fn stale_pin(revision"
[`restore`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/layout.rs#L48 "pub async fn restore(client"
[`Curtain::hang`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/curtain.rs#L68 "pub fn hang() -> Option<Self>"
[`Driver::finished`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/driver.rs#L105 "fn finished(&mut self, attempt: u64"
[`leave`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/app.rs#L396 "pub(crate) fn leave(&mut self"
[`stop_with`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/notify.rs#L55 "fn stop_with("
[`Message::Unlocked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/app.rs#L309 "// The only `iced::exit()`."
[`fade`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/curtain.rs#L243 "fn fade("
[`LockChanged`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/focus_grab.rs#L138 ".try_send(Event::LockChanged(locked));"
[`exit`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/main.rs#L60 "pub mod exit {"
[`deskshell-lock.service`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/packaging/systemd/deskshell-lock.service#L38 "RestartPreventExitStatus=2 4"
