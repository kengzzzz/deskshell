# Greeter

The greeter is the login screen before any session runs. greetd starts it, and the two talk over a socket. The greeter shows the PIN field, and greetd runs PAM and starts the session. It has a Hyprland of its own, which ends with it.

Describes v0.8.0. The code is in `crates/deskshell-greeter`, `packaging/greetd`. [All pages](README.md)

## What runs where

![greetd starts the wrapper script as the user greeter. The script starts and watches a Hyprland, and Hyprland starts deskshell-greeter. The greeter sends requests to greetd over a socket and gets prompts and results back. greetd runs PAM. After a login it starts deskshell session as the user who logged in. The greeter reads files with the users, the key owners, the failed tries and the pictures, and it checks whether a key is plugged in.](img/greeter.svg)

PAM runs in greetd and not in the greeter, so the greeter needs no special rights. After a login the greeter and its Hyprland end first, then greetd starts the session. The session itself is on [its own page](session.md).

## Before it shows

greetd runs a small shell script, and the script does the rest. [`deskshell-greeter.sh`]

|  | Step | Detail | Code |
| --- | --- | --- | --- |
| 1 | Wait for the graphics driver | 10 s at most. At boot, greetd can be faster than the driver. |  |
| 2 | Cancel an old login | If an earlier greeter died in the middle of a login, greetd still holds it. The next greeter would get its answers. | [`cancel_stale`] |
| 3 | Clear the text console | It takes the color of the greeter, so nothing flashes between the two. |  |
| 4 | Start Hyprland, which starts the greeter | It runs with an English keyboard, without a session bus and without X11. |  |
| 5 | Wait until the greeter shows | The greeter writes a file when its first window is up. If that takes over 30 s, the script stops Hyprland. Seconds in which no monitor is connected do not count. | [`hang_guard`] |

If the greeter ends without a login, the script does not end. It shows a short text with “Press Enter to try again” and the way to a text login. If the script ended, greetd would end too and start again and again, until systemd gives up.

## One login

| Idle | Key check | Login | Starting |
| --- | --- | --- | --- |
| The user picks a name and types the PIN. | Enter takes the PIN out of the field and looks for the key again. | greetd runs PAM and passes its questions on. | The view fades, then greetd is asked to start the session. |
| The field works only with a key plugged in and no lockout. | Without a key it goes back to Idle, and greetd hears nothing. | A failure is cancelled at greetd and leads back to Idle. | The greeter ends, and greetd starts the session. |

Only the check that belongs to this Enter can start the login. The answer of an older check cannot. [`key_checked`] Every answer of greetd carries the number of its login, and one with an old number is dropped. [`greetd`]

| greetd answers | What the greeter does | Code |
| --- | --- | --- |
| A hidden question with “pin” in it | Sends the PIN, once per login | [`auth_reply`] |
| Any other question, or a second one | Cancels the login. It counts as failed. | [`cancel_and_fail`] |
| A message with “touch” in it | Shows the touch prompt and confirms the message | [`ack`] |
| Another message | Shows the text and confirms it. PAM waits for this. |  |
| The login failed, or another error | Cancels, because greetd keeps a failed login until then. Shows the result. | [`error`] |
| The login worked | Fades for 260 ms, waits 90 ms, asks for the session | [`timer`] |

If a login has no result after 45 s, the greeter does not cancel it. greetd would only handle the cancel after PAM is done. Instead the power buttons come back, because a restart is the way out of a hanging PAM call. [`WATCHDOG`]

The rules for the PIN, the key and the lockout are the same as on the [lock screen](unlock.md).

## Users

The names come from `/etc/deskshell/greeter.toml`. Without a list there, the greeter shows everyone who has a line in `/etc/Yubico/u2f_mappings`, in the order of that file. [`Config::users`] A listed user without a line there can be picked, but cannot type a PIN. With more than one user, the last one who logged in is picked at the start. [`read_last_user`]

The same file sets the session command and its environment.

## The screen goes off

After 300 s without input the greeter clears the PIN and turns the screen off. This waits while a login runs. [`fire`] The key that wakes the screen does not get into the PIN. [`key`]

| On | Turning off | Off | Turning on |
| --- | --- | --- | --- |
| Keys type. | The command is on its way to Hyprland. Keys do not type. | The first key or mouse move wakes the screen. | The command is on its way. Keys do not type. |
| 300 s without input lead to the next state. | Input now turns the screen on again right after. | Hyprland does this by itself. | Without a good answer the screen counts as off. |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The greeter or its Hyprland crashes, or does not show in 30 s | The script waits for Enter, cancels the old login and starts again. | A text console with “Press Enter to try again” |
| greetd does not answer | Before the start, the script waits up to 10 minutes and tells so after 3 s. During a login, the login fails and the next request connects again. | A text on the console, or the error on the login screen |
| The PIN is wrong | The login is cancelled. PAM counts the failure. | A message and the tries left |
| greetd does not start the session in 15 s | The power buttons come back. | The view of the start, with power buttons |
| The config file is broken or lists nobody | No login is possible here. The power buttons work. | The reason, in place of the PIN field |
| The key file `u2f_mappings` cannot be read | Every user counts as having a key. PAM still decides. | Nothing |
| A picture makes the greeter crash | The next start skips that picture. [`Guard::load`] | The first letter of the name, or a plain background |

[`deskshell-greeter.sh`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/packaging/greetd/deskshell-greeter.sh#L78 "run_greeter() {"
[`cancel_stale`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/greetd.rs#L356 "pub async fn cancel_stale("
[`hang_guard`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/packaging/greetd/deskshell-greeter.sh#L60 "hang_guard() {"
[`key_checked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L400 "fn key_checked(&mut self"
[`greetd`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L459 "fn greetd(&mut self, reply"
[`auth_reply`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L487 "fn auth_reply("
[`cancel_and_fail`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L556 "fn cancel_and_fail(&mut self"
[`ack`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L576 "fn ack(attempt: u64)"
[`error`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L563 "fn error(&mut self, attempt"
[`timer`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L427 "fn timer(&mut self, timer"
[`WATCHDOG`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/flow.rs#L13 "pub const WATCHDOG"
[`Config::users`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/config.rs#L123 "pub fn users(&self, mappings"
[`read_last_user`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/inputs.rs#L70 "pub fn read_last_user(cache"
[`fire`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/idle.rs#L90 "pub fn fire(&mut self, now"
[`key`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/idle.rs#L45 "pub fn key(&mut self, now"
[`Guard::load`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-greeter/src/pictures.rs#L61 "pub fn load<T>("
