# Vendored crates

## iced_wgpu 0.14.0

A copy of the crates.io release with four changes, kept in `iced_wgpu.patch`. The root `Cargo.toml` swaps it in through `[patch.crates-io]`, so iced and `iced_exwlshell` build against it.

### Device hook

Why: iced_wgpu opens its wgpu device with `Adapter::request_device` and no way to add Vulkan extensions. Hyprland on NVIDIA accepts only block-linear dmabufs for capture, and importing those into the shell's device needs `VK_EXT_image_drm_format_modifier`, which wgpu 27 never enables (decision 9 in `docs/plan.md`).

The change: `iced_wgpu::window::compositor::set_device_hook` registers a function that opens the device in place of `request_device`. `deskshell-wl` uses it to open the device through wgpu-hal's `open_with_callback` with the extra extensions. A hook that returns `None` leaves the upstream behaviour.

Drop this change when iced moves to a wgpu release that enables the extension itself (wgpu-hal 30 does) and lets the app request the matching feature.

### Image uploads on the calling thread

Why: upstream decodes non-RGBA image handles, and uploads RGBA images of 2 MiB and more, on a worker thread that calls `Queue::submit`. wgpu 27 drops and reconfigures a surface through `vkDeviceWaitIdle` without the lock that guards `vkQueueSubmit`, so a submit from a second thread breaks Vulkan's host synchronization rules. deskshell keeps every submit on the presenting thread (`docs/specs/wl.md`, "GPU submits").

The change: the worker's jobs run on the calling thread, which is the presenting thread. Results still go through the worker's channel and reach the cache on the next draw, so redraws and allocation callbacks behave as upstream. The channel is unbounded, because the thread that sends now also receives. Large or non-RGBA images now decode and upload in the frame that first draws them.

Drop this change when wgpu takes the queue lock in surface drop and configure, or iced stops submitting from its worker.

### Held frames

Why: a surface that closes itself was redrawn once more before it was removed, with a view that was already empty. That blank buffer reached Hyprland right before the layer was destroyed, so its fade-out had nothing to show and the panel vanished at once.

The change: `Renderer::hold` marks the frame being drawn, and `window::compositor::present` returns before it takes a surface texture when the mark is set. Nothing is committed, so the surface keeps its last buffer. The pre-present callback is not called either, because it asks for a frame callback that would never come without a commit. The next draw clears the mark. `deskshell_ui::hold` is the widget that calls it, and the shell shows it for every surface that is closed but not gone yet. Offscreen rendering ignores the mark, and so does the tiny-skia renderer.

Drop this change when iced lets an application skip a present.

### Suboptimal frames

Why: Hyprland sends every surface its dmabuf feedback again when an output comes or goes, also a headless one. NVIDIA's driver (seen on 620.85.02) then reports every later frame of that swapchain as suboptimal, even when the feedback did not change. It stops only when the surface is configured again. iced ignores the flag and wgpu 27 logs a warning for each such frame, so a bar with a moving spectrum wrote 60 lines a second and pushed everything else out of the journal.

The change: when the frame that `window::compositor::present` takes is suboptimal, it gives the frame back, configures the surface at the same size and draws into the new swapchain in the same call. No frame is skipped. It does this once per present, so a driver that always says suboptimal still shows its frames.

Drop this change when iced configures the surface again after a suboptimal frame. A newer wgpu is not enough. wgpu 30 only logs it at debug level.

Drop the copy when none of the changes is needed.

To update: copy the new release from the cargo registry, apply `iced_wgpu.patch`, and add the `LICENSE` file (MIT, from the iced repository at the release tag).

After an update, check the held frame by hand. No test in the gate fails when it stops working, because the tests draw offscreen, where the mark is ignored. Three parts can get lost: the skip in `present`, the clear in `reset` and the mark in `Hold::draw`. In a guest from `dev/vm`, open the launcher, click outside its card and see that it fades out. Without the skip or the mark it vanishes at once. Do not use Esc for this check. The launcher faded on Esc without the fix too, in all ten trials. A lost clear does not show there, because every surface has its own renderer and does not come back after its close, so look for that line in the diff.

## exwlshellev 0.21.4

A copy of the crates.io release with six changes, kept in `exwlshellev.patch`. The root `Cargo.toml` swaps it in through `[patch.crates-io]`, so iced_exwlshell builds against it.

### Unmap before the close

Why: when a shell closes, exwlshellev hands `Closed` to iced_exwlshell before it destroys the layer. iced_exwlshell drops the wgpu surface there, and wgpu waits in `vkDeviceWaitIdle` with no limit. On 2026-11-19 that wait never returned on NVIDIA, and the invisible share picker stayed mapped and took every click.

The change: right before `Closed`, a layer's `zwlr_layer_surface_v1` role is destroyed and the connection flushed. The compositor unmaps it, so a close that hangs leaves nothing on screen and nothing taking input. The `wl_surface` stays alive until after the wgpu surface is gone, as Vulkan's Wayland surface rules require. A null buffer would unmap too, but Hyprland takes its fade-out snapshot at unmap, and with the buffer already gone the panel would vanish without a fade.

Drop this change when an exwlshellev release unmaps before `Closed` itself.

### Smaller buffer before the smaller size

Why: upstream commits a new layer size at once and draws the new buffer after the configure. Hyprland resizes the box on the first commit and scales the old, larger buffer into it, so a layer that shrinks shows its old content squashed until the new buffer comes.

The change: a size that is smaller on an axis and larger on none is not sent at first. The surface draws at the smaller size, and `set_size` goes out in a second commit after the frame callback of that buffer. Hyprland fits a mapped layer to a buffer that comes without layer state, so the box and the buffer change in the same frame, unless Hyprland arranges the monitor before the size goes out (see the limit below). It keeps the top left corner when it does that. A size that moves the corner, for example on a layer anchored to the bottom, goes out in the same commit as its buffer instead, and so does a size that is set before the first frame. Sending both in one commit every time was tried first. Hyprland then moves the box on its next animation tick, and a media popover that shrank while it faded in had a stretched last row for one frame in 4 of 15 opens.

A larger size, a new anchor and a size before the first configure go out at once, as upstream. A later size replaces one that waits. Other layer state that is sent between the smaller buffer and its size takes the size along, because Hyprland arranges the layer again on any layer state.

Before the smaller buffer goes one empty commit with a frame callback. Mesa makes a new fifo object for each swapchain size. Hyprland keeps the wait for a presentation on the surface, but `CFifoProtocol::onMonitorPresent` clears it only through the fifo objects that exist at that moment (seen in 0.57.2). If the last frame at the old size is presented after the old object is gone and before the new one is there, the surface keeps waiting, and the smaller buffer is held until that monitor presents again. Everything the surface sends after that waits too, so no timer in the client can free it. This is a Hyprland bug. The fix there would be to clear the wait and unlock the surface when its fifo object is destroyed (`destroyResource` in `Fifo.cpp`). The protocol lets a compositor clear the barrier early so that a client can go on. That would also cover a larger size, which has no empty commit here and can still hang. One grow of the media popover did in the guest.

The callback of the empty commit normally comes after that presentation, because Hyprland sends it when it draws the next frame. It only makes the hold less likely. With `render:new_render_scheduling` Hyprland can draw ahead and send the callback before the last frame is presented. In the guest 2 of 133 shrinks hung for 1.5 to 2.4 s without the empty commit. With a draw made 20 ms slower on purpose 2 of 12 hung without it and 0 of 42 with it. The code before this change hung too.

The first buffer of a layer needs two empty commits. Hyprland sends its callback when it maps the layer, before it draws anything, so the callback of one empty commit still comes before the first presentation. The toasts shrink right after their first buffer on about half of their opens. In the guest the first presentation came after the old fifo object was gone in 11 of 12 such opens with one empty commit and in 0 of 9 with two. The layer fade hid this case in the earlier guest runs. The motion drivers fade a layer over one second, so the monitor presents every refresh and a held buffer waits for one frame only. With Hyprland's animations off, as in the default guest image, it could wait until something else draws. That hang was not seen: 23 slowed opens with one empty commit and no animations all went through.

A present that fails draws nothing, and iced only logs a timeout. While a smaller size waits, the surface is drawn again 16 ms after each missed present, so the smaller buffer does not wait for the next change on that surface. It tries twice for each new size and then waits for the next ordinary redraw, because a held, hidden or broken surface can miss every present. A present that times out blocks the loop for a second each time, so more tries would freeze the shell for longer than a late shrink is worth.

Not covered: a present that Vulkan rejects after iced asked for the frame callback commits nothing, so the callback never comes and the surface draws nothing until something else commits it. Upstream has this for every draw, but a waiting shrink makes it worse, because it sends no commit of its own while the slot is taken and the old buffer keeps its picture and its clicks.

The size waits for a frame callback on purpose, although nothing in deskshell may wait for a frame to finish its business. This is bounded, because the buffer decides what is seen and what is hit. Hyprland tests the pointer against the surface's own size, not against the box. A hidden layer gets no callback and keeps the old size at the compositor until it is shown again, and then the buffer and the size follow within a few frames. There is no deadline that sends the size alone. It would squash the old buffer, the old buffer would still take clicks below the new edge, and a held buffer would hold the size back as well.

The limit: between the smaller buffer and its size Hyprland still knows the old size. If another layer on that monitor maps, unmaps or sends layer state in that time, Hyprland arranges every layer and puts the old box back for one frame. The last row of the smaller buffer is then stretched over the old area. The size that follows puts the box right.

`src/layout_tests.rs` reads the requests from the other end of a socket. `vendor` is outside the workspace, so `cargo test --workspace` does not run these tests. Run them after every change here, in a copy outside the repository:

```sh
dir=$(mktemp -d) && cp -r vendor/exwlshellev/. "$dir" && (cd "$dir" && cargo test --lib)
```

Drop the empty commits when Hyprland clears that wait with the fifo object, or on the surface itself.

Drop this change when exwlshellev sends a smaller size after its buffer, or Hyprland keeps the old box until a layer commits a buffer of the new size.

### Input in the order it was made

Why: exwlshellev hands iced_exwlshell every event of one read from the socket and then asks it once to act. iced_exwlshell passes them to the widgets window by window, all with the last pointer position and all to the view from before the read. When the program was busy for a moment, one read holds many events, and four things go wrong:

- A release and the motion after it come in one read. The release is then tested where the pointer is now, so the click is lost, or a press goes to the button beside the one that was meant. A wheel step goes to the slider beside it in the same way.
- Keys for two windows change their order. A PIN typed while the focus goes to the other output reached the lock as 456123.
- A click after keys meets a view that does not know them yet. The arrow in the PIN field belongs to the PIN it was drawn with, so the click does nothing after new digits.
- A motion in one window and a key in another change their order. The greeter swallows the key that wakes the screen, so a digit after the motion was lost.

The change: iced_exwlshell acts on what came before first when, in the same read, one of these comes:

- a pointer or a finger moves, enters or leaves after a press, a release or a wheel step
- a key, a button, a wheel step or a touch is for another window than the one before it
- a button, a wheel step or a touch comes after a key, or a key after one of those
- a key is for another window than the last motion, or a motion for another window than the last key

`Batch::splits` in `src/events.rs` decides that, and the loop in `src/lib.rs` calls it. `src/layout_tests.rs` has a table of batches for it, and four tests that play the compositor on a socket and send the input in one write. A read without such a pair goes out in one piece, as upstream.

The cost: each split is one more dispatch, which a program that is not busy does for every read anyway. A motion alone never splits, also when it crosses windows. The other rules add nothing for the pointer on its own, because it cannot press in another window without entering it, and that splits by the first rule. They only add a dispatch where keys and the pointer, or keys for two windows, meet in one read.

Drop this change when iced_exwlshell keeps the order, the pointer position and the view of each event.

### A frame callback ends with its `done`

Why: when a window closed, exwlshellev destroyed the frame callback that was still out. The focus grab of the shell reads the same connection on a thread of its own, so that thread can be handling the callback's `done` at that moment. wayland-backend 0.3.17 destroys the object after a `done` without a second look, and panics with "NULL user data on object" when it is already gone. The shell aborted on that once in a guest on 2026-12-25.

The change: exwlshellev keeps no handle of the callback, and only `done` destroys it. A `done` for a window that is gone does nothing, because window ids are never used twice. `src/layout_tests.rs` closes a window from inside the handler of the `done`, which aborts without the change.

The cost: if the compositor drops the surface without a `done`, the client's side of the callback stays until the process ends. That is about 270 bytes for each close (measured), so 500 closes a day keep at most 135 kB.

Drop this change when wayland-backend looks whether the object is alive before it destroys it after an event.

### A key repeat is marked and comes after the release

Why: exwlshellev typed a held key again as soon as its timer ran out, before it handled the events of the same read. When the program was busy for longer than the repeat delay, the release waited in the socket and the key was typed twice. A digit of the PIN could double that way. The repeat also looked like a new press, so nothing could drop it.

The change: the timer only notes the key in `repeat_due`. `repeat_key` in `src/lib.rs` queues it after the events of the read, when the timer still holds its token. A release, a new press and a new focus take the token. The repeat goes out with `repeat` set. xkb then leaves it out of a compose sequence, as winit does.

`src/layout_tests.rs` stalls the loop past the delay with a release, or a release and a new press, in the socket. One read takes everything that waits (84 kB in the test, libwayland 1.26).

Not covered: when the compositor stalls between the press and the release, the key repeats, because nothing says yet that it is up. Who must not type twice has to drop the marked repeats, as the lock and the greeter do.

Drop this change when exwlshellev marks repeats and looks at the release first.

### No refresh without a size

Why: the loop skips a surface that is 0 x 0, but its pending refresh still asked for a timeout of zero, so the loop never slept. On 2026-12-27 the lock used a full core on an output that Hyprland had left without a mode.

The change: a surface without a size asks for no timeout. The configure that brings a size asks for a refresh itself.

Drop this change when `refresh_timeout` upstream checks the size.

Drop the copy when none of the changes is needed.

To update: copy `Cargo.toml`, `README.md` and `src` of the new release from the cargo registry, apply `exwlshellev.patch`, and add the `LICENSE` file (MIT, from waycrate/exwlshelleventloop at the release tag).
