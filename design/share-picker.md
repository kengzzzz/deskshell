# Screen share picker

When an app wants to share the screen, the desktop portal asks the user what the app may see. deskshell shows that question as a panel with live previews of all screens and windows. A choice gives the portal one line, and every other way out is a cancel.

Describes v0.8.0. The code is in `crates/deskshell/src/share_picker.rs`, `crates/deskshell/src/shell/share_link.rs`, `crates/deskshell/src/panel/share`, `crates/core/src/share.rs`. [All pages](README.md)

## What runs where

![An app asks the portal for a picture of the screen. The portal runs the share-picker command. It first looks for the target of a recording. Otherwise it asks the shell over IPC. The shell loop shows the picker panel, which uses pictures from the capture thread. For a region it shows the selector. The answer goes back to the portal. When no shell answers, share-picker becomes hyprland-share-picker.](img/share-picker.svg)

The portal knows only a program that it runs and whose output it reads. So `share-picker` is a second name for the `deskshell` program, and it passes the question on to the running shell.

## One question, one answer

The shell keeps the call of `share-picker` open while the user chooses. Each call gets exactly one line, and an empty line is a cancel. [`ShareReply`]

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | The portal starts `share-picker` with the list of windows in an environment variable. | The numbers in that list are the ones that the portal understands. | [`main`] |
| 2 | If a [recording](recording.md#from-key-to-video) has just left its target, the command answers with it and no panel shows. | The user chose the target of the recording already. | [`decide`] |
| 3 | Otherwise it calls `sharepicker pick` on the shell and waits up to 5 minutes. | People need time to choose. A normal IPC call has 2 s. | [`pick`] |
| 4 | The shell shows the panel. A picker that is already open closes first, and its caller gets an empty line. | Two questions at the same time would be easy to mix up. | [`share_pick`] |
| 5 | The choice goes back as one line. For a region the selector runs first, inside the same call. | The portal gets a finished box and needs no other tool. | [`share_choice`] |
| 6 | The command prints the line and exits. Without a choice it prints nothing. | The portal takes an exit without a line as a cancel. | [`Outcome::Answer`] |

## The panel

Screens and “Select region” are on the left, and windows are in a grid on the right. The windows are sorted by workspace, then from left to right. The focused window is selected at the start, so Enter shares the window that the user was in. [`parse_windows`] [`initial_selection`]

Every preview is a [live thumbnail](thumbnails.md). Until its first picture comes, a window shows the icon of its app. The list of windows does not change while the panel is open. A window that closes stays in the list, but its preview goes away. [`ask_captures`] [`follow`]

`deskshell record pick` opens the same panel to choose what to record. Then the texts say “Record”, and there is no Remember switch.

| Input | Result |
| --- | --- |
| Arrows | Move the selection. The arrow to the left from the first column of windows goes to the first screen. |
| Tab, Shift+Tab | Next and previous, around the end |
| Enter, a double click, or the button at the bottom | Answers with the selection |
| Space, or the switch | Turns Remember on or off. It is off each time the panel opens. |
| Esc, Cancel, or a click beside the panel | Cancels |

## The answer line

The line is `[SELECTION]`, then the flags, a slash and the target. The only flag is `r`, for Remember. It tells the portal that the app may get the same target again without a question. Whether that happens is up to the portal and the app. [`reply`]

| Choice | Target | Where it comes from |
| --- | --- | --- |
| Screen | `screen:NAME` | The name of the monitor in the compositor |
| Window | `window:ID` | The number from the list of the portal. A recording knows only the address of the window, so `share-picker` looks up the number in the list. If the window is gone, the answer is a cancel. [`resolve`] |
| Region | `region:NAME@X,Y,W,H` | The box from the [screenshot selector](screenshot.md#one-screenshot). The selector counts real pixels and the portal wants points, so each edge is divided by the scale of the monitor and rounded. Width and height are at least 1. [`region_target`] |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The shell does not run, or it stops during the choice | `share-picker` becomes `hyprland-share-picker`, with the same arguments. | The portal's own picker |
| That program is not installed either | Nothing is printed, so the portal cancels. | The app shares nothing |
| Nobody chooses for 5 minutes | The call ends as a cancel. The other picker does not start. | The panel closes |
| The process of the caller is gone | The shell sees the closed socket and closes the panel or the region selector. | The panel closes |
| A password prompt has the keyboard | The answer is a cancel at once. | No panel |
| The session is locked when the region is chosen | The selector does not run, and the answer is a cancel. | The lock screen |
| Another panel opens, or a screenshot starts during the region | The answer is a cancel. | The other panel or selector |
| The app asks two times | Each request gets its own panel. An earlier choice is not used again. | The panel shows again after the first choice |

[`ShareReply`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/pickers.rs#L66 "pub struct ShareReply"
[`main`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/share_picker.rs#L35 "pub fn main(args"
[`decide`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/share_picker.rs#L67 "fn decide("
[`pick`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/share_picker.rs#L124 "pub(crate) fn pick(socket"
[`share_pick`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/share_link.rs#L14 "pub(super) fn share_pick("
[`share_choice`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/shell/share_link.rs#L59 "pub(super) fn share_choice("
[`Outcome::Answer`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/share_picker.rs#L52 "let _ = writeln!(out, \"[SELECTION]{line}\");"
[`parse_windows`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/share.rs#L25 "pub fn parse_windows("
[`initial_selection`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/share.rs#L158 "pub fn initial_selection("
[`ask_captures`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/share/mod.rs#L502 "fn ask_captures("
[`follow`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/share/mod.rs#L559 "fn follow(&mut self"
[`reply`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/share.rs#L250 "pub fn reply("
[`resolve`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/share_picker.rs#L96 "fn resolve("
[`region_target`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/pickers.rs#L163 "pub fn region_target("
