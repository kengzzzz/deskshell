# Session start

The login runs `deskshell session`. It starts Hyprland as a systemd user unit, waits until Hyprland is ready, and then starts the shell and the other session programs. It stays until Hyprland ends, and puts the user's environment back.

Describes v0.9.0. The code is in `crates/deskshell/src/session.rs`, `crates/deskshell/src/launch.rs`, `crates/deskshell/src/watchdog.rs`, `crates/deskshell/src/sd_notify.rs`, `packaging/systemd`. [All pages](README.md)

## What runs where

![greetd runs deskshell session as the login process. It writes its files, sets the environment in the systemd user manager and asks it to start the units of the login watcher and Hyprland, then of the shell, idle and wallpaper. Hyprland puts its display names into the user manager. The watcher watches the login process. The shell starts an app with deskshell launch, which asks systemd for a scope and then becomes the app.](img/session.svg)

The login process does not start Hyprland itself. It asks the user's systemd for each unit and waits for the answer. The numbers show the order.

## From login to the shell

Each step waits for the one before it. The first three steps start nothing, and a login that fails there only ends. The files are in `$XDG_RUNTIME_DIR/deskshell`. When a later step fails, Hyprland's unit is stopped, the environment is put back and the login ends with an error. [`run`]

|  | Step | Limit | Code |
| --- | --- | --- | --- |
| 1 | Take `session.lock`, so only one login of the user can run a session | 5 s | [`take_lock`] |
| 2 | Refuse if Hyprland's unit or `graphical-session.target` is not stopped. If an earlier session left its files, clean up after it. | 10 s | [`check`] |
| 3 | Write `session.state` with the values to put back later, and `session.env` with the seat for Hyprland |  | [`Files::write`] |
| 4 | Start the login watcher. It is ready once it holds this login process. | 10 s | [`start`] |
| 5 | Set the environment in the user manager | 10 s for each call | [`plan`] |
| 6 | Start Hyprland's unit and wait until Hyprland says it is ready | 30 s | [`deskshell-hyprland.service`] |
| 7 | Wait until `WAYLAND_DISPLAY` and `HYPRLAND_INSTANCE_SIGNATURE` are in the user manager. Hyprland puts them there after it says it is ready, and the shell needs both. | 30 s, read every 100 ms | [`ready`] |
| 8 | Start `deskshell-session.target`. It brings up `graphical-session.target` with the shell, idle and wallpaper, and the user's autostart programs. | 30 s | [`deskshell-session.target`] |

### A locked start

`deskshell session --locked` is for a session that starts at boot, before anybody has logged in. The lock screen is then the login screen. It adds three things:

1. Before step 1 it waits up to 10 s for a GPU in `/dev/dri`, because the graphics driver may still be loading. [`render_node`]
2. Hyprland gets the option `--locked-cmd`. It is locked before it shows a picture, and it runs `deskshell session first-lock`, which starts the lock screen. [`first_lock`]
3. Between steps 7 and 8 it asks Hyprland if it is locked, and waits up to 20 s for the lock screen. If the answer is no, or does not come in 10 s, the session ends. [`confirm_lock`]

A program can wait for the first unlock. Its unit gets the drop-in `after-unlock.conf`, which makes it wait for `deskshell-first-unlock.service`. That unit ends its start when Hyprland reports that the session is not locked, and stays active, so a later lock does not stop the program. [`wait_unlocked`] [`after-unlock.conf`]

## The environment

Programs of the session take their environment from the systemd user manager. This manager can outlive a logout, so the session records each value that it changes.

| Variables | What happens | Code |
| --- | --- | --- |
| `WAYLAND_DISPLAY`, `DISPLAY`, `HYPRLAND_INSTANCE_SIGNATURE` | Removed first, so an old value cannot look like a ready Hyprland in step 7 | [`STALE`] |
| What the login has and the manager lacks or has with another value | Set in the manager. A name or value that systemd would refuse is left out. | [`plan`][plan-2] |
| `XDG_CURRENT_DESKTOP`, `XDG_SESSION_DESKTOP`, `XDG_MENU_PREFIX`, `XDG_SESSION_TYPE`, `XDG_BACKEND` | Always set to the values for Hyprland on Wayland | [`FORCED`] |
| Values of the login shell, such as `PWD`, `SHLVL` and `TERM` | Never set in the manager | [`DENIED`] |
| The seat, such as `XDG_VTNR` and `XDG_SESSION_ID` | Given only to Hyprland's unit, through `session.env` | [`SEAT`] |

At the end, each recorded name gets its old value back or is removed. Then the two files are deleted. Hyprland's unit runs this as its last command, also after a crash. The login process runs it again after that, and finds nothing left to do. [`cleanup`]

## Starting an app

The shell starts each app with `deskshell launch -- PROGRAM`. The app then runs in its own systemd scope, not in the unit of the shell. It keeps running when the shell stops or crashes.

1. Search the program in `PATH`. If it is not there or cannot run, stop here. [`find_program`]
2. Ask systemd for a scope with the PID of this process. The name is `app-DESKTOP-PROGRAM-ID.scope`, where the ID is random. [`start_scope_wait`]
3. Wait until systemd has moved the process into the scope. Bus and systemd together have 10 s. [`join_scope`]
4. Close the bus connection and replace this process with the program. The PID, the folder and the environment stay the same. Only `INVOCATION_ID` is changed to the one of the scope. [`exec`]

The app joins its scope before its own code runs, so every process that it starts is in the scope too. Scopes go into `app-graphical.slice`, or into `background-graphical.slice` with `--background`. Both slices stop with the session, and the apps in them end.

The shell changes a few variables for itself, for example it removes `DISPLAY`. Programs that it starts get the original values. [`restore_env`]

## The end of a session

Log out runs `deskshell session stop`, which asks systemd to stop Hyprland's unit. systemd passes the stop on to the two targets. The shell, idle and wallpaper stop first, Hyprland after them, and the login watcher last. The login process sees that the unit is stopped and exits. [`stop`] [`deskshell-hyprland.service`][deskshell-hyprland.service-2]

If the login process is killed, the watcher does this work. It holds the process through a pidfd and compares its start time, so it never follows another process with the same PID. [`watch`]

| Ask | Stop | Clean up |
| --- | --- | --- |
| The watcher sends SIGTERM to Hyprland's unit. | It asks systemd to stop the unit. systemd kills what is left after 10 s. | It puts the environment back, if Hyprland's unit has not done it. |
| Goes on after 10 s if the unit still runs. | Both states together take 2 min at most. | It tries again for up to 10 s if systemd does not answer. |

### When the shell stops alone

systemd starts the shell again 1 s after it ends, for any reason other than a requested stop. A panic in the shell ends the process at once, so it never runs on in a half working state. The panics caught on purpose, for example while an image is read, are the exception. [`panic hook`] [`deskshell.service`]

A shell that hangs is found by the systemd watchdog. The UI loop sends a sign of life every 3.3 s. After 10 s without one, systemd kills the shell and starts it again. [`Watchdog::ping`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The user already has a running session | The second login ends with an error and changes nothing in the first one. | The greeter again |
| The user manager does not answer in 10 s | Nothing is started. | The greeter again |
| Hyprland does not start, or its names do not come in 30 s | The unit is stopped, the environment is put back. | The greeter again |
| A locked start finds no lock | The session ends before the shell or any autostart program runs. The lock unit is stopped too. | The greeter |
| Hyprland's unit ends during the session | The targets stop, the environment is put back, the login ends without an error. | The greeter |
| The connection to the user manager drops, for example when systemd restarts itself in an update | The login process connects again for up to 10 s and goes on waiting. If that fails, the login ends with an error. | Nothing, or the greeter |
| Hyprland does not stop in 2 min | The login process puts the environment back and exits anyway. | The greeter |
| The shell ends again and again | systemd stops trying at its start limit. `deskshell restart` clears the limit and starts the shell again. | No bar |
| An app is not found, or systemd gives it no scope | It is not started. | A toast with the reason |

[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L450 "async fn run<B: Bus>("
[`take_lock`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L521 "async fn take_lock("
[`check`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L539 "async fn check<B: Bus>("
[`Files::write`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session/state.rs#L63 "pub fn write(&self"
[`start`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L577 "async fn start<B: Bus>("
[`plan`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session/env.rs#L67 "pub(super) fn plan("
[`deskshell-hyprland.service`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/packaging/systemd/deskshell-hyprland.service#L26 "TimeoutStartSec=30"
[`ready`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L706 "async fn ready<M: Manager>("
[`deskshell-session.target`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/packaging/systemd/deskshell-session.target#L10 "BindsTo=graphical-session.target"
[`render_node`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L625 "async fn render_node("
[`first_lock`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L666 "async fn first_lock<M: Manager>("
[`confirm_lock`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L643 "async fn confirm_lock<B: Bus>("
[`wait_unlocked`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/lock.rs#L13 "pub fn wait_unlocked()"
[`after-unlock.conf`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/packaging/systemd/after-unlock.conf#L8 "Requires=deskshell-first-unlock.service"
[`STALE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session/env.rs#L29 "pub(super) const STALE"
[plan-2]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session/env.rs#L84 "manager.get(name) != Some(&value)"
[`FORCED`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session/env.rs#L8 "pub(super) const FORCED"
[`DENIED`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session/env.rs#L37 "const DENIED: ["
[`SEAT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session/env.rs#L32 "pub(super) const SEAT"
[`cleanup`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L904 "async fn cleanup<M: Manager>("
[`find_program`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/launch.rs#L140 "fn find_program(program: &OsStr"
[`start_scope_wait`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/systemd.rs#L430 "pub async fn start_scope_wait("
[`join_scope`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/launch.rs#L206 "async fn join_scope("
[`exec`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/launch.rs#L85 "let error = command.exec();"
[`restore_env`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell.rs#L297 "pub(crate) fn restore_env("
[`stop`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L413 "async fn stop<M: Manager>("
[deskshell-hyprland.service-2]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/packaging/systemd/deskshell-hyprland.service#L10 "PropagatesStopTo="
[`watch`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/session.rs#L996 "async fn watch<B: Bus>("
[`panic hook`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panic.rs#L16 "if !in_catch_zone()"
[`deskshell.service`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/packaging/systemd/deskshell.service#L14 "Restart=always"
[`Watchdog::ping`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/watchdog.rs#L54 "pub fn ping("
