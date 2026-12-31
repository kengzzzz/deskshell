# Live thumbnails

The overview and the screen share picker show live pictures of windows and screens. A thread of the shell asks Hyprland for the pictures and keeps the newest one of each target. The panel draws it straight from the memory that Hyprland wrote, or from one copy of it.

Describes v0.9.0. The code is in `crates/wl`, `crates/deskshell/src/capture.rs`. [All pages](README.md)

## What runs where

![Inside the deskshell daemon, the open panel gives its windows and screens to the target list on the main thread. The target list starts and stops targets on the capture thread, which answers with events. The capture thread has its own Wayland connection to Hyprland, asks for frames, and creates the buffers. Hyprland writes the picture into a buffer. The thumbnail widget in the panel draws the shown buffer. The capture thread puts GPU commands into a list, and the main thread submits them.](img/thumbnails.svg)

Everything but Hyprland is in the shell process. The capture thread has a Wayland connection of its own, so a protocol error there does not touch the panels.

## One picture

The [overview](overview.md) asks for every window that it shows. The [share picker](share-picker.md) asks for every screen and every window in its list. When the list changes, only the difference starts or stops. When the panel closes, every target stops at once, and the thread waits without work.

The [`thumbnail`] widget scales the picture to fit its card and keeps the aspect ratio. Until the first frame, the card shows the icon of the app. The order of the steps below is in [`Machine`], one per target, which does no input or output itself.

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | The first panel that wants a picture starts the capture thread. It gets the GPU device that the panels use. | The panel can draw a buffer of the capture thread only when both use one device. | [`start_capture`] |
| 2 | The thread finds the window by its Hyprland address, or the screen by its name, and opens a capture session. Hyprland answers with the size and the formats. | Hyprland maps an address to a window handle that the capture protocol accepts. | [`begin`] |
| 3 | It creates a buffer of that size, and asks for a frame into it. | The size is the size of the window or screen, not of the card. | [`allocate`] |
| 4 | Hyprland says that the frame is ready. For a GPU buffer, the thread then waits for the fence of the buffer. | Ready means that the copy is queued on the GPU. The fence tells when it is done. | [`export_sync_file`] |
| 5 | It compares the new frame with the one that is shown. An equal frame is dropped. | Hyprland can send a new frame when nothing in it changed. Without this step, a panel would draw itself, cause a new frame, and draw again without end. | [`Comparer`] |
| 6 | A changed frame becomes the shown one, and the panel draws again. | One event per target waits at most, so a busy window cannot fill the queue of the shell. | [`Publish`] |

## Two kinds of memory

| dmabuf | Shared memory |
| --- | --- |
| The picture stays in GPU memory. Hyprland writes it and the panel draws it, with no copy between them. | Hyprland writes the picture into normal memory. The thread compares it there and uploads it when it changed. |
| The compare runs on the GPU too. | It works everywhere and costs more CPU time. |

The thread takes dmabuf when all of these are true, and shared memory when one of them is not:

- The GPU device was opened with the Vulkan extensions for it. deskshell adds them with [`install_device_hook`] before the first panel opens.
- Hyprland captures on the same GPU.
- One format and memory layout is in all three lists. They hold what Hyprland offers for this target, what Hyprland can import, and what the driver can export. [`intersect`] finds the common entries.
- No dmabuf failed for this target since the panel opened.

A window takes a format with transparency first, and a screen takes one without. [`choose`] decides this.

### Why the main thread submits the GPU work

The capture thread needs the GPU for two things. The first is a small copy from each new dmabuf, which puts its memory into a known state. The second is the compare. It only records the commands and puts them into a list. The main thread sends them to the GPU, in one batch. The reason is a Vulkan rule. When a panel closes, the main thread waits for the whole device, and no other thread may send work during that wait. The type [`Uploads`] gives the capture thread the queue without the function to send.

## Buffers and time

Each target has up to three buffers, made when they are needed. One is shown, one can be with Hyprland, and one can still be in use by the GPU. [`Slot`] has the state of each.

| Free | Attached | Pending | Shown |
| --- | --- | --- | --- |
| Can go to Hyprland, but only after the GPU finished each panel frame that drew it. | Hyprland can write into it. | Written. It waits for the fence and the compare. | The panel draws it. It never goes to Hyprland in this state. |

| Limit | Value | Code |
| --- | --- | --- |
| Frames per second for one target | At most 30. The time counts from the moment the last frame was ready. | [`MAX_FPS`] |
| Side of a picture | 16384 pixels. A larger target gets no picture. | [`MAX_SIDE`] |
| Fence | 1 s, then the frame shows anyway. | [`FENCE_TIMEOUT`] |
| Compare on the GPU | 250 ms, then the frame counts as changed. | [`DEADLINE`] |
| First copy of a new dmabuf | 2 s, then the session uses shared memory. | [`INIT_TIMEOUT`] |
| GPU work that waits for the main thread | 2 s for the oldest, then new work is refused until the main thread submits again. | [`STALE`] |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| A window closes | Its capture ends and the target leaves the list. | The card leaves the overview. In the picker it shows the app icon. |
| A capture session stops, but the window is still there | A new session starts after 500 ms. The wait doubles up to 5 s, and a frame that shows sets it back. | The last picture stays. |
| A screen goes away | The target waits for a screen with the same name, unless the panel stops asking for it. | The picker drops the card of the screen. |
| A dmabuf cannot be made, or Hyprland cannot import it | The target uses shared memory until the panel closes. The next opening tries dmabuf again. | Nothing. |
| A capture into a dmabuf fails | This session goes on with shared memory. | Nothing. |
| A capture into shared memory fails | The thread asks again after 1 s. | The last picture, or the app icon. |
| The GPU does not answer a compare | Frames show without a compare. A compare that was not sent yet is dropped. | The pictures go on. The panel draws more often than it needs. |
| The Wayland connection of the thread ends | The thread connects again after 100 ms. The wait doubles up to 5 s, and goes back to 100 ms after a connection that lasted 10 s. All targets start again. | The last pictures stay and move again later. |
| Hyprland offers no format that works | The target stays without a picture. The log has a warning. | The app icon. |

[`thumbnail`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/widget.rs#L25 "pub fn thumbnail<'a, Message: 'a>("
[`Machine`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/machine.rs#L69 "pub(crate) struct Machine {"
[`start_capture`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell.rs#L2449 "fn start_capture(&mut self) {"
[`begin`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/worker.rs#L729 "fn begin(&mut self, index: usize, now: Instant) -> bool {"
[`allocate`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/worker.rs#L1329 "fn allocate(&mut self, live: &mut Live, slot: usize) {"
[`export_sync_file`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/worker.rs#L1571 "memory::export_sync_file(fd.as_fd())"
[`Comparer`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/compare.rs#L28 "pub(crate) struct Comparer {"
[`Publish`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/worker.rs#L1296 "Action::Publish(slot) => {"
[`install_device_hook`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/lib.rs#L131 "pub fn install_device_hook() -> bool {"
[`intersect`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/modifiers.rs#L7 "pub(crate) fn intersect("
[`choose`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/machine.rs#L297 "pub(crate) fn choose("
[`Uploads`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/submit.rs#L182 "pub(crate) struct Uploads(wgpu::Queue);"
[`Slot`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/ring.rs#L6 "pub(crate) enum Slot {"
[`MAX_FPS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/capture.rs#L8 "pub const MAX_FPS: u32"
[`MAX_SIDE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/shot/plan.rs#L8 "pub(crate) const MAX_SIDE: u32"
[`FENCE_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/worker.rs#L99 "const FENCE_TIMEOUT: Duration"
[`DEADLINE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/compare.rs#L24 "pub(crate) const DEADLINE: Duration"
[`INIT_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/worker.rs#L106 "const INIT_TIMEOUT: Duration"
[`STALE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/submit.rs#L92 "pub(crate) const STALE: Duration"
