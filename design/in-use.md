# Mic and camera dots

The bar shows a dot while an app uses the microphone or the camera, and the tooltip names the app. The shell only watches. It never opens either device for this.

Describes v0.9.2. The code is in `crates/media/src/mic`, `crates/system/src/camera`, `crates/deskshell/src/in_use.rs`, `crates/deskshell/src/bar/in_use.rs`. [All pages](README.md)

## What runs where

![The sound server tells the mic service which streams record. The kernel tells the camera watcher when a camera node opens or closes, and the watcher then looks in /proc for who holds it. Both give their users to the shell loop, which finds the names and draws the dots in the bar.](img/in-use.svg)

The two sides have nothing in common but the dots. Each one works when the other fails.

## When the microphone counts as in use

The service has its own connection to the sound server and follows all sources, all recording streams and their apps. It never records. A stream counts as a use of the microphone when all of these are true:

| Check | Why | Code |
| --- | --- | --- |
| The stream is not paused | A paused stream gets no sound | [`counts`] |
| It is not a level meter | A volume control only draws a moving bar from it | [`Output.meter`] |
| It is not the shell's own | The bar's [spectrum](media.md#the-spectrum) is a recording too | [`Output.claimed_pid`] |
| Its source is a real device and not the monitor of an output | Recording the sound of the desktop is not the microphone | [`Source::hardware`] |
| The source runs | A stream can wait on a source that is asleep | [`Source.running`] |

### Virtual microphones

A noise filter records the real microphone and offers a virtual one. The apps then record the virtual one. So when a recording feeds a virtual microphone, the service names the apps that read that one, through up to three such steps. [`Graph::recording`]

When nobody reads the virtual microphone, the filter itself is named. When only level meters read it, no dot shows. [`hidden`]

The mute state does not matter. An app that records a muted microphone still gets a dot.

## When the camera counts as in use

The watcher never opens a camera, because that could turn it on or block another app. It works in these steps:

1. The kernel's inotify reports each open and close of `/dev/video*`, and nodes that come and go. [`NODE_EVENTS`] Without such an event the thread sleeps.
2. After an event the watcher looks through the open files and the memory maps of all processes in `/proc` for one that holds the node. [`scan_process`] When more events come during the look, it looks again, up to 8 times. [`MAX_ROUNDS`]
3. One second after the last event it looks once more.
4. Processes that belong together count as one. A child is merged into the highest parent that also holds a camera. [`group`]

Only a node that belongs to a real device counts. [`is_hardware`] A virtual camera works like the virtual microphone. When the program that feeds it holds the real camera, the readers of the virtual camera are named. [`uses`]

The shell cannot look into the processes of another user. When the last event of a node is an open and no process with that node is found, the user is “Unknown app”.

## The dots and the names

| In use for less than 1 s | In use for 1 s | No longer in use |
| --- | --- | --- |
| Nothing shows. Apps often open a device for a moment to see what it can do. | The dot shows, in one color for the microphone and another for the camera. The tooltip names the apps. | The dot goes away at once. |
| The time counts for each recording and each camera. | The microphone is always first. | There is no last-used list. |

Both waits are in the services, so the shell loop only gets users that count. [`Hold::update`] [`settle`]

### From a process to a name

The first answer wins. [`Namer::name`]

1. The process, or one of its parents, owns a window. The name is the app's name from its desktop entry, or the window's class.
2. The process runs in a systemd unit made for an app. The name comes from the unit's name. [`unit_id`]
3. The name of the process.
4. “Unknown app”.

The process of a microphone user is known only when the app speaks PipeWire itself. [`Client.sec_pid`] For an app that speaks the PulseAudio protocol the name is the one it gave to the sound server. [`bar_in_use`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The sound server goes away | All microphone users are cleared. The service connects again after 200 ms, then waits longer each time up to 5 s. | No microphone dot until it is back |
| The server's list has an entry that cannot be read | The entries before it count, and the list is asked for again after 5 s. [`retry_later`] | A user may be missing for a few seconds |
| `/proc` cannot be read, or the shell stops during the look | The last known holders stay. [`keep_previous`] | The dot as it was |
| So many events come at once that the kernel drops some | The watcher starts a new watch on every camera and compares. [`recover`] | Nothing |
| The camera watcher cannot start | The log has one warning. The rest of the shell works. | No camera dot until the shell starts again |
| An app records from the sound card without the sound server | The service does not see it. | No microphone dot |

[`counts`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/rules.rs#L307 "fn counts(&self"
[`Output.meter`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/rules.rs#L95 "meter: prop("
[`Output.claimed_pid`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/rules.rs#L96 "claimed_pid: number("
[`Source::hardware`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/rules.rs#L49 "fn hardware(&self"
[`Source.running`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/rules.rs#L63 "running: full.state"
[`Graph::recording`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/rules.rs#L380 "fn recording(&mut self"
[`hidden`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/hold.rs#L25 "fn hidden(&self"
[`NODE_EVENTS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/mod.rs#L163 "const NODE_EVENTS"
[`scan_process`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/scan.rs#L230 "fn scan_process("
[`MAX_ROUNDS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/mod.rs#L170 "const MAX_ROUNDS"
[`group`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/scan.rs#L104 "pub fn group("
[`is_hardware`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/scan.rs#L48 "fn is_hardware("
[`uses`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/decide.rs#L71 "pub(crate) fn uses("
[`Hold::update`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/hold.rs#L62 "pub fn update("
[`settle`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/decide.rs#L164 "pub(crate) fn settle("
[`Namer::name`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/in_use.rs#L26 "pub fn name(&mut self"
[`unit_id`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/in_use.rs#L99 "fn unit_id("
[`Client.sec_pid`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/rules.rs#L119 "sec_pid: number("
[`bar_in_use`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/shell/bars.rs#L959 "fn bar_in_use(&mut self"
[`retry_later`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mic/service.rs#L354 "fn retry_later("
[`keep_previous`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/mod.rs#L402 "fn keep_previous("
[`recover`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/system/src/camera/mod.rs#L522 "fn recover("
