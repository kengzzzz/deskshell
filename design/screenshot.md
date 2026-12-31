# Screenshots

The shell first takes a picture of every monitor and then shows the selector on top of these still pictures. So the selector is never in a screenshot, and what the user selects cannot move. The result is saved as a file and copied to the clipboard.

Describes v0.8.0. The code is in `crates/deskshell/src/screenshot`, `crates/deskshell/src/shell/screenshot_link.rs`, `crates/wl/src/shot.rs`, `crates/core/src/screenshot`. [All pages](README.md)

## What runs where

![A key or the launcher asks the shell loop for a screenshot. The shell loop reads the lock state from systemd. It starts a capture thread that gets one picture of each monitor from Hyprland, shows a selector surface on each monitor, and starts a save thread that writes a PNG file. Then it starts a clipboard serve process, and satty when the user presses Edit.](img/screenshot.svg)

The capture has its own connection to Hyprland and uses the `ext-image-copy-capture` protocol. It does not depend on the shell's own drawing. The [color picker](color-picker.md) and the region of the [screen share picker](share-picker.md) use the same capture and the same selector.

## One screenshot

`deskshell ipc screenshot area` shows the selector. `full` takes all monitors at once and shows nothing. After step 3 the command gets its answer, which is `ok`, `locked` or `busy`.

The lock is read again at every step that could show or keep a picture, because the session can lock at any moment. Only a lock service that systemd reports as `inactive` counts as unlocked. If the state cannot be read, the session counts as locked. [`unlocked`]

|  | Step | What can end it here | Code |
| --- | --- | --- | --- |
| 1 | A new run gets a number. A run that still waits, captures or selects ends. | For `area`, a password prompt that has the keyboard. A toast says so. `full` goes on. | [`screenshot_trigger`]<br>[`Flow::reserve`] |
| 2 | The lock is read. | The session is locked. | [`locked`] |
| 3 | The run starts. | A newer run came in the meantime. | [`screenshot_start`] |
| 4 | It waits until a panel that just closed is off the screen. That is Hyprland's fade time and one frame more. | Nothing | [`Clearance::wait`] |
| 5 | The lock is read again. Then all monitors are captured together. | The lock or, for `area`, a prompt. One monitor fails, or 2 s pass. | [`screenshot_check`]<br>[`shot::capture`] |
| 6 | The lock is read after the capture. | If it is locked, the pictures are dropped. | [`capture_then_check`] |
| 7 | For `area`, a selector opens on each monitor once its picture is ready. The lock is read before each one. | The lock, Esc, a prompt that opens | [`screenshot_convert`] |
| 8 | The part is cut out and saved. | The lock before the save | [`save_then_check`] |
| 9 | It is copied and a notification shows it. | The lock before the copy. The saved file is removed again. | [`screenshot_saved`] |

## The selector

Each monitor has its own selector, and a selection stays on the monitor where it started. The label at the selection shows its size in real pixels. [`surface_message`]

| Input | Result |
| --- | --- |
| Drag | Takes that part. Under 4 pixels wide or high it does not count, and the user can drag again. |
| Enter, or Screen in the toolbar | Takes the whole monitor that has the keyboard or the click. |
| Key 3, 5 or 0, or a delay in the toolbar | The selector closes and a small pill counts down 3, 5 or 10 s. Then everything is captured again and the selector comes back. This makes it possible to catch an open menu. |
| Esc or a right click | Ends the run. Nothing is saved. |

## The picture

A part or one monitor is cut out of its picture without any scaling, in the real pixels of that monitor.

`full` puts all monitors into one picture, placed as Hyprland places them. Monitors can have different scales. The picture uses the highest one, so the sharpest monitor keeps its real pixels and the others are enlarged. An area that no monitor covers is black. [`pixels::layout`] [`pixels::compose`]

The mouse cursor is not in the picture.

## File, clipboard, Edit

Each screenshot is a PNG in `$XDG_STATE_HOME/screenshot-notifications`. Only the user can read the folder and the files. After each save the oldest go, so that 100 stay. Only files with a name that the shell itself makes are counted and deleted. [`save`] [`prune_fd`]

The clipboard gets the same PNG, and a BMP for apps that do not take PNG. If both together are over 64 MiB, only the PNG is offered. How the copy works is on the [clipboard page](clipboard.md#deskshell-copies-something). [`bmp_beside`]

The notification has an **Edit** button that opens the file in [satty](https://github.com/gabm/Satty.md). It works as long as the notification is in the history and the file exists. An edited picture is saved in `~/Pictures/Screenshots` or copied. The file must be a normal file with one of the shell's own names, checked right before satty starts. [`edit_path`] [`satty_argv`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| A password prompt opens during the selection | The selector closes, because the prompt needs the keyboard. | “Screenshot unavailable” |
| One monitor gives no picture in 2 s | The whole run ends. There is no screenshot with a monitor missing. | “Screenshot failed” with the reason |
| The file cannot be written | Nothing is copied. | “Screenshot failed” |
| The copy fails | The file stays and Edit works. | “Screenshot saved. Couldn't copy to the clipboard” |
| The session locks while the selector is open | The selector stays behind the lock. After the unlock the user can go on. | The selector again |
| A monitor goes away while the selector is open | Its selector closes. The run ends when it was the last one. | The selector on the other monitors |
| The file of an old notification was deleted | Edit does not start satty. | “Screenshot no longer available” |

[`unlocked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L152 "pub fn unlocked("
[`screenshot_trigger`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L233 "pub(super) fn screenshot_trigger("
[`Flow::reserve`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/flow.rs#L88 "pub fn reserve("
[`locked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L157 "pub async fn locked("
[`screenshot_start`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L334 "fn screenshot_start("
[`Clearance::wait`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/clearance.rs#L69 "pub fn wait(&mut self"
[`screenshot_check`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L448 "fn screenshot_check("
[`shot::capture`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/wl/src/shot.rs#L63 "pub fn capture("
[`capture_then_check`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L171 "async fn capture_then_check<"
[`screenshot_convert`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L475 "pub(super) fn screenshot_convert("
[`save_then_check`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L190 "async fn save_then_check<"
[`screenshot_saved`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/screenshot_link.rs#L597 "fn screenshot_saved("
[`surface_message`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/mod.rs#L332 "fn surface_message("
[`pixels::layout`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/screenshot/pixels.rs#L171 "pub fn layout(placements"
[`pixels::compose`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/screenshot/pixels.rs#L273 "pub fn compose(layout"
[`save`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/save.rs#L125 "pub fn save(dir"
[`prune_fd`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/save.rs#L166 "fn prune_fd("
[`bmp_beside`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/copy.rs#L16 "pub fn bmp_beside("
[`edit_path`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/save.rs#L214 "pub fn edit_path("
[`satty_argv`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/notice.rs#L115 "pub fn satty_argv("
