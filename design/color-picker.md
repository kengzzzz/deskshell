# Color picker

The color picker shows a still picture of every monitor with a loupe beside the pointer. A click takes the color of one real pixel, copies it as `#RRGGBB` and gives it back to the command that asked.

Describes v0.8.0. The code is in `crates/deskshell/src/screenshot/pick.rs`, `crates/deskshell/src/shell/pick_link.rs`, `crates/core/src/screenshot`. [All pages](README.md)

## What runs where

![A script or a key calls deskshell ipc screenshot pick, which waits for its answer. The shell loop captures all monitors from Hyprland and shows a selector with a loupe on each. After a click it reads the lock state from systemd, takes the color from the picture and starts a clipboard serve process. Then it answers the call.](img/color-picker.svg)

Until the selector shows, a pick runs like an [area screenshot](screenshot.md#one-screenshot), with the same lock checks. The launcher can start one too. Then nobody waits for an answer, and the toast shows the color.

## From click to color

The loupe shows 11 by 11 pixels of the picture, with the chosen one in the middle and its color below. It stays beside the pointer and moves to the other side near an edge. [`loupe_position`] [`sample`]

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | Each pointer move is turned into a pixel of the picture, for width and height on their own. | A monitor with a fractional scale has no whole number of pixels per point. | [`pixel_at`] |
| 2 | A click takes the pixel that the loupe shows at that moment. | The user gets the color that was on the screen, not one beside it. | [`pick_message`] |
| 3 | The selector closes and the lock is read. | A click while the lock comes up must not read or log anything. | [`pick_picked`] |
| 4 | The color is read from the picture in memory. | The picture is from before the selector, so the loupe is never in it. | [`pick_checked`] |
| 5 | The color is copied as text. If a lock is seen before the copy is confirmed, the copy is stopped. | Nothing should change behind a lock. | [`pick_lock_seen`] |
| 6 | A toast shows the color and the command gets its answer. | Both come after the copy, so a script can paste at once. | [`pick_copied`] |

## The answer

`deskshell ipc screenshot pick` waits up to 5 minutes and prints one line. Every way out gives exactly one answer. If the command is stopped, the selector closes. How the copy works is on the [clipboard page](clipboard.md#deskshell-copies-something). [`pick_sweep`] [`pick_hangup`]

| Answer | When |
| --- | --- |
| `#RRGGBB` | A color was picked, also when only the copy failed |
| `cancelled` | Esc, a right click, a newer pick or screenshot, a panel that opens before the selector shows, or a clipboard Clear during the copy |
| `locked` | The session is locked, or its state cannot be read |
| `busy` | A password prompt has the keyboard |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The capture fails or takes over 2 s | The pick ends with `cancelled`. | “Color pick failed” with the reason |
| The copy fails | The command still gets the color. | “Color not copied” with the color |
| A password prompt opens during the pick | The selector closes and the answer is `busy`. | “Color picker unavailable” |
| The command waits longer than 5 minutes | The selector closes. | The selector is gone |

[`loupe_position`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/screenshot.rs#L113 "pub fn loupe_position("
[`sample`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/screenshot/pixels.rs#L84 "pub fn sample("
[`pixel_at`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/screenshot.rs#L97 "pub fn pixel_at("
[`pick_message`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/screenshot/mod.rs#L389 "fn pick_message("
[`pick_picked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/pick_link.rs#L185 "pub(super) fn pick_picked("
[`pick_checked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/pick_link.rs#L209 "fn pick_checked(&mut self"
[`pick_lock_seen`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/pick_link.rs#L347 "pub(super) fn pick_lock_seen("
[`pick_copied`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/pick_link.rs#L293 "fn pick_copied(&mut self"
[`pick_sweep`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/pick_link.rs#L125 "pub(super) fn pick_sweep("
[`pick_hangup`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/pick_link.rs#L164 "fn pick_hangup("
