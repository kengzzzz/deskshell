# Screen recording

`deskshell record` starts a recording of the focused window, and the same command stops it. gpu-screen-recorder makes the video. deskshell chooses the target and the sound, shows that a recording runs, and tells the user where the file is.

Describes v0.9.1. The code is in `crates/deskshell/src/record_cmd`, `crates/deskshell/src/bar/recording.rs`, `crates/wl/src/edge.rs`. [All pages](README.md)

## What runs where

![The first deskshell record process owns the recording. It writes its process number to the lock file, the target to the target file and starts gpu-screen-recorder, which asks xdg-desktop-portal-hyprland for a picture. The portal runs share-picker, which takes the target file. When the video file has data, the owner writes the state file, and the bar shows the pill. A second deskshell record process reads the lock file and signals the owner. A click on the pill signals the recorder.](img/recording.svg)

The files are in `$XDG_RUNTIME_DIR/deskshell/record`, a folder that only the user can open. The owner is one process that lives as long as the recording. The shell only shows the pill, so a restart of the shell does not stop a recording.

## From key to video

gpu-screen-recorder gets its picture through the desktop portal, and the portal asks which screen or window to share. For a recording this is already decided, so the owner leaves the answer in a file and no picker shows. The recorder waits behind a gate until this file is there.

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | The process locks the `lock` file and writes its process number and start time. | Only one process can own a recording. A second one finds the owner here. | [`take`] |
| 2 | It chooses the target and the sound, and makes sure that `~/Videos` exists. | The recorder must know all of this when it starts. The file name has the date and the time. | [`own`] |
| 3 | It starts a gate process that waits for one byte on a pipe. | The recorder must not ask the portal before the answer is ready. | [`start_gated`] |
| 4 | It writes the target file, then opens the gate. The gate process becomes gpu-screen-recorder and keeps its process number. | The target file names that process, so a file without a running recorder is not used. | [`write`] |
| 5 | The portal runs `share-picker`, which takes the file away and answers with the target. | The file works once. If nobody takes it, it is removed after 5 s. | [`take`][take-2] |
| 6 | Every 100 ms the owner looks at the video file. When it has data, the red edge and the pill show. | The signs mean that a video is being written, not only that a key was pressed. | [`record`] |
| 7 | The recorder ends. The signs go away, and a toast names the file. Its Open button opens the video. | The lock is free before the toast shows, so a new recording can start at once. | [`Ended::Saved`] |

## Target, sound and signs

`deskshell record` takes the focused window, or the focused screen when no window has the focus. `deskshell record pick` opens the [share picker](share-picker.md) first. The video is AV1 at 60 frames per second with Opus sound, with the pointer in the picture. [`bare_target`] [`recorder_args`]

A window gets only the sound of its own app. deskshell asks the sound server for all playing streams and keeps those whose process is the window's process or a child of it. When the app plays nothing at the start, the recorder gets the class and the process name of the window instead. [`for_window`] [`descends`]

| Target | Sound | Red edge | Pill in the bar |
| --- | --- | --- | --- |
| Window | The streams of that app | On the monitor where the window was at the start | Yes, with the time |
| Screen | Everything from the default output | On that monitor | No, because the bar is in the picture |
| Region, only from the picker | Everything from the default output | On the monitor of the region | No, because the bar can be in the picture |

### The red edge

The edge is a line of 3 points on all four sides of the monitor. It takes no clicks and no keys. The owner process draws it, not the shell, so it goes away with the recording and needs no message to anyone. It is a normal overlay surface, so the compositor decides whether a picture of the screen contains it. If the monitor is unplugged, the edge tries again every second and comes back. [`Edge::show`] [`STRIPS`]

### The pill

The pill has a red dot and the time since the first data. A click stops the recording. The shell watches the `state` file and also the recorder process that the file names. So the pill shows again after a restart of the shell, and it goes away when the recorder is gone, even if the file stays. While a fullscreen window covers the bar on every monitor, the text is not updated. [`follow`] [`seconds`] [`StopRecording`]

## The second press

A press is a new process that finds the lock taken. It reads the owner from the file, checks that this process still runs with the same start time and name, and sends it a signal. It tries for 500 ms, because a new owner may not have written its number yet. What the press does depends on how far the owner is. [`press`] [`send`]

| Picker open | Before the start | Recording | Toast shows |
| --- | --- | --- | --- |
| The picker closes and nothing is recorded. | The owner sees the press before it starts the recorder and stops. | The recorder gets SIGINT, finishes the file and exits. | The lock is free already. |
| No message shows. | No message shows. | The toast shows the saved file. | A press starts a new recording. |

If the owner process is killed, the kernel sends SIGTERM to the recorder, so no recording goes on without its edge. If a recorder is still left from an earlier owner, the next press stops that one and starts nothing. [`gate`] [`toggle`] [`pick_or_press`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| gpu-screen-recorder is not installed | Nothing starts. | A critical toast that says so |
| The recorder writes nothing for another reason | The empty video file is removed. The output of the recorder stays in the `log` file. | A critical toast with the path of the log |
| A press comes after the recorder starts, but before the first data | The recorder can end without a video. Then this counts as a recording that wrote nothing. | The critical toast from the row above |
| The recorder crashes after some data | The edge and the pill go away. The file stays as it is. | The normal toast for a saved file |
| The target file cannot be written | The gate process is killed before it becomes the recorder. | A critical toast with the reason |
| The window closes before the portal asks | `share-picker` answers with a cancel, so nothing is recorded. It never takes a screen instead, because that would show more than the user asked for. [`resolve`] | A critical toast that says that the window closed |
| The sound server does not answer | The class and the process name of the window are used. | Nothing |
| The red edge cannot be drawn | The recording goes on. The edge tries again every second. | No edge, one line on the error output |
| The shell does not run | A recording without the picker still works. `record pick` ends with an error. | The edge, but no pill and no toast from deskshell. For `pick`, one line on the error output |
| Hyprland does not answer | There is no target, so nothing starts. | One line on the error output |

[`take`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/owner.rs#L24 "pub fn take(dir"
[`own`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L129 "async fn own("
[`start_gated`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L626 "fn start_gated("
[`write`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/handoff.rs#L77 "pub fn write(dir"
[take-2]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/handoff.rs#L99 "pub fn take(dir"
[`record`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L516 "async fn record<F"
[`Ended::Saved`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L274 "Ended::Saved(name) => {"
[`bare_target`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L413 "fn bare_target("
[`recorder_args`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L435 "fn recorder_args("
[`for_window`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/audio.rs#L35 "fn for_window("
[`descends`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/audio.rs#L77 "fn descends("
[`Edge::show`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/wl/src/edge.rs#L55 "pub fn show("
[`STRIPS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/wl/src/edge.rs#L37 "const STRIPS"
[`follow`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/state.rs#L54 "pub fn follow("
[`seconds`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/bar/recording.rs#L79 "pub fn seconds("
[`StopRecording`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/shell/bars.rs#L1426 "Request::StopRecording => {"
[`press`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/owner.rs#L56 "pub fn press("
[`send`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/owner.rs#L90 "pub fn send(proc"
[`gate`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L663 "fn gate(fd"
[`toggle`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L374 "fn toggle(dir"
[`pick_or_press`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/record_cmd/mod.rs#L321 "async fn pick_or_press("
[`resolve`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/share_picker.rs#L95 "fn resolve("
