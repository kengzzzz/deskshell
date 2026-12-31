# Shell loop and panels

The shell is one process with one message loop. Services watch the system on their own tasks and threads and send what changed to that loop. The loop holds all state, draws the bars and opens at most one panel at a time.

Describes v0.9.1. The code is in `crates/deskshell/src/shell.rs`, `crates/deskshell/src/shell/popover.rs`, `crates/deskshell/src/shell/clearance_link.rs`, `crates/deskshell/src/services.rs`, `crates/deskshell/src/panels.rs`, `crates/deskshell/src/panel`, `crates/deskshell/src/feed.rs`, `crates/deskshell/src/view.rs`, `crates/deskshell/src/probe.rs`. [All pages](README.md)

## What runs where

![Services in the shell process watch D-Bus, sound, files and Hyprland and send new state to the shell loop. The loop sends commands back. deskshell ipc reaches the loop through the IPC server. The loop gives Hyprland its surfaces, gets keys and pointer events, and tells systemd that it is alive.](img/shell.svg)

Every arrow into the shell loop is one message. No other thread changes the state of a bar or a panel.

## The loop

A key press, a click, a new network, a finished download and an IPC call are all one kind of value, a `Message`. The loop takes one message, changes the state and starts follow-up work. [`Shell::handle`]

A message also says whether it may change all surfaces, one, or none. Only those are drawn again. An idle shell therefore draws its bars once a minute, for the clock. [`redraw_scope`]

Work that waits or blocks does not run in the loop. It runs in a tokio runtime with two worker threads and at most two threads for blocking calls. Some services have a thread of their own. [`WORKERS`] Most services hand over their newest state, so a slow moment skips old values and never builds a queue of them.

Programs that the user starts go through `deskshell launch`. Each gets its own systemd scope, so it keeps running when the shell restarts. [`app_argv`]

### Services at the start

These services start one after the other, before the loop. A step that asks a bus waits at most 5 s, then the shell goes on without it. [`START_TIMEOUT`]

| Service | It needs | Without it |
| --- | --- | --- |
| Tray and media players | Session bus | No tray icons, no media pill |
| Camera and recording state | Device and runtime files | No camera dot, no recording pill |
| Sound, microphone, spectrum | PulseAudio socket | No volume control, no microphone dot, no event sounds |
| [Network and Bluetooth](network.md) | System bus | The bar shows both as off |
| [Displays](displays.md), [power](power.md), [stats](stats.md), updates | Device files, Hyprland | Each part that is missing stays off by itself |

## Opening a panel

There are eleven panels. The launcher, overview, clipboard, keybindings, power menu, share picker and AUR review cover the whole monitor. The Hub, calendar, media and updates are popovers under the bar. [`Panel::fullscreen`]

A bar click, a key bind through `deskshell ipc` or another panel can ask for one. The request passes these checks in this order.

|  | Check | If it matches | Code |
| --- | --- | --- | --- |
| 1 | The IPC call already timed out | Skipped, so a late toggle does nothing | [`route`] |
| 2 | Media panel, but no player runs | Stays closed | [`media_refused`] |
| 3 | Updates panel, but no update runs | Stays closed | [`updates_refused`] |
| 4 | A password or PIN prompt is on screen | Stays closed | [`auth_refuses_panel`] |
| 5 | This panel is already open | A toggle closes it, a show changes nothing | [`Manager::command`] |
| 6 | Another panel is open | That one closes, this one opens |  |
| 7 | Nothing above matched | It opens |  |

### Place and keyboard

From the bar it opens on the monitor of that bar, otherwise on the monitor that Hyprland has in focus. [`choose_output`] An open tray menu and tooltip close first.

A popover hangs 6 px under the bar. The media and updates popovers line up with their pill and follow it when the pill moves. A popover that replaces another one appears in place, without the small drop. [`open_panel`]

A panel takes the keyboard when it appears. A popover also asks Hyprland for a focus grab, which reports the first click outside of it. A full panel needs none, because it covers the monitor itself. [`grab_window`]

## Closing a panel

The open panel closes on Esc, a click outside its card, the same toggle again, another panel, an action that is done, or the loss of its monitor.

| Asked | Open | Closed |
| --- | --- | --- |
| The surface is requested. Moves, sizes and a close that come now wait in line. | The panel gets its own messages. Its services and timers run. | The state is gone at once. The surface keeps its last picture until it is removed. |
| One request per surface is on its way. Newer ones replace each other while they wait. | Only one panel can be in this state. | Hyprland fades that picture out. |

The line matters because the toolkit runs each request as its own task, and two tasks can arrive in the wrong order. Without it, a panel that closes right after it opens could stay on screen. [`Margins::close`]

A message for a panel that is already closed is dropped. [`panel_message`] The panel also stops its [window thumbnails](thumbnails.md). [`close_panel`]

## Lock and prompts

**While the session is locked**, the shell keeps running. The lock screen is another process that covers everything. An open popover closes, because the lock ends its focus grab. A full panel stays open below the lock screen.

The IPC call `lock lock` cancels an open color pick and starts the lock. It answers only after Hyprland has confirmed the lock, or with an error after 20 s. The call `lock isLocked` also says yes while the lock process restarts after a crash, because the session is still locked then. [`session_locked`] [`LOCK_WAIT`]

**While a password or PIN prompt is on screen**, it alone gets the input:

- An open panel stays visible, but keys and clicks do nothing in it. [`inert`]
- No panel and no tray menu opens. [`auth_refuses_menu`]
- A share request gets an empty answer, which the portal reads as a cancel. [`auth_refuse_picker`]
- A screenshot selection is cancelled before it appears. [`auth_cancels_selection`]

A card that only asks for a touch on a security key takes no keyboard, so panels work as usual beside it.

## Two small panels

**The power menu** has five actions, which are lock, log out, suspend, reboot and power off. It opens with Lock selected. A letter or an arrow only moves the selection, and Enter or a click runs it. No second question follows. The letters also work while the keyboard layout is not Latin. [`key_message`] The menu closes first, then the command starts. [`Action::command`]

**The keybindings panel** lists the binds that Hyprland knows. It reads them at each open and shows the last list until the answer is there. A bind without a description is left out. [`set_binds`] Binds that differ only in a direction or a number at the end become one row, such as “Focus workspace” with the keys 1 to 9. [`fold`] Five panels add their own keys, which Hyprland does not know.

The groups fill four columns so that the tallest column is as short as possible. The card keeps the height of the full list while a search runs. [`partition`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| A second shell is started | The IPC socket is locked by the first one, so the second exits. | “deskshell is already running” |
| The loop hangs | The loop tells systemd every 3.3 s that it is alive. After 10 s of silence systemd ends the shell and starts it again. | The bars go away and come back |
| A bug makes the shell panic | The process ends at once and systemd starts it again after 1 s. A panic inside an image decoder is caught, and that picture is left out. [`install_with`] | The bars go away and come back, or one picture is missing |
| A service does not start | The shell goes on without it. It is tried again at the next shell start. | That part of the bar is empty, a warning is in the journal |
| The loop is too busy for an IPC call | The caller gets an error after 2 s. The late call is skipped. | The key press does nothing |
| Hyprland offers no focus grab | Popovers open without it. | A click outside does not close a popover, Esc does |
| The event socket of Hyprland is lost | The shell connects again, after 100 ms at first and up to 5 s later. Then it reads the whole state again. | Tabs and workspaces stand still for that time |
| The monitor of the open panel goes away | The panel closes. | No panel |

[`Shell::handle`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell.rs#L832 "fn handle(&mut self, message: Message)"
[`redraw_scope`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell.rs#L590 "fn redraw_scope(message: &Message)"
[`WORKERS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/runtime.rs#L8 "pub const WORKERS"
[`app_argv`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panel/mod.rs#L91 "pub fn app_argv("
[`START_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/services.rs#L35 "const START_TIMEOUT"
[`Panel::fullscreen`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panels.rs#L67 "pub fn fullscreen(self)"
[`route`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panels.rs#L180 "pub fn route(cancelled: bool"
[`media_refused`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/media.rs#L37 "pub(super) fn media_refused"
[`updates_refused`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/install.rs#L269 "pub(super) fn updates_refused"
[`auth_refuses_panel`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/auth_link.rs#L332 "pub(super) fn auth_refuses_panel"
[`Manager::command`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panels.rs#L306 "Actions { close: self.open.take().map(|open| open.id), open: None }"
[`choose_output`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panels.rs#L244 "pub fn choose_output"
[`open_panel`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell.rs#L2032 "fn open_panel(&mut self, open: Open<window::Id>, replaces: bool)"
[`grab_window`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/ui/src/focus_grab.rs#L62 "pub fn grab_window("
[`Margins::close`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/margins.rs#L149 "pub(super) fn close(&mut self, id: window::Id)"
[`panel_message`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell.rs#L1920 "\"dropped a message for a panel that closed\""
[`close_panel`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell.rs#L2231 "fn close_panel(&mut self, id: window::Id)"
[`session_locked`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell.rs#L707 "async fn session_locked("
[`LOCK_WAIT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/ipc/src/table.rs#L7 "pub const LOCK_WAIT"
[`inert`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/auth/inert.rs#L15 "pub fn inert<'a, Message, Theme, Renderer>("
[`auth_refuses_menu`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/auth_link.rs#L351 "pub(super) fn auth_refuses_menu"
[`auth_refuse_picker`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/auth_link.rs#L361 "pub(super) fn auth_refuse_picker("
[`auth_cancels_selection`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/auth_link.rs#L381 "pub(super) fn auth_cancels_selection"
[`key_message`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panel/power.rs#L297 "pub fn key_message(key: &Key"
[`Action::command`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panel/power.rs#L94 "pub fn command(self) -> Vec<String>"
[`set_binds`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panel/keybindings/mod.rs#L138 ".filter(|bind| !bind.description.is_empty())"
[`fold`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/core/src/keybindings.rs#L293 "pub fn fold(binds: &[Bind<'_>])"
[`partition`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/core/src/keybindings.rs#L477 "pub fn partition(weights: &[usize], count: usize)"
[`install_with`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/panic.rs#L12 "pub fn install_with("
