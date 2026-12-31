# Wallpaper

`deskshell-wallpaper` draws one picture on every monitor. It scales the picture once for each monitor size, gives the result to Hyprland and then sleeps until a monitor changes. It is its own small process and does not use the GPU.

Describes v0.8.0. The code is in `crates/deskshell-wallpaper`. [All pages](README.md)

## What runs where

![Hyprland tells deskshell-wallpaper the size and scale of each output. If there is no buffer for that size, the picture file is read, cropped and scaled into a new buffer. The buffer goes to Hyprland as shared memory.](img/wallpaper.svg)

The file is read only when an output needs a size that has no buffer. Two monitors of the same size share one buffer.

## From the file to the screen

The picture is `~/.config/deskshell/wallpaper.png`. The type is taken from the content, so a JPEG with this name works too. The lock screen shows the same file. [`path`]

1. Each output gets one layer behind all windows. It takes no mouse and no keyboard input. [`add_output`]
2. Hyprland sends the size of the layer and the scale. The size in pixels is the layer size times the scale, also for a scale such as 1.25. [`pixel_size`]
3. If there is a buffer of this size, it is used. If not, the file is read and decoded once for all outputs that need it. [`content`]
4. The largest part from the middle of the picture that has the shape of the output is cut out and scaled. Nothing is stretched, and there are no bars. [`crop`]
5. A part more than twice as wide or high as the output is first made smaller with a simple average. That keeps the memory for the scaling small. [`box_step`]
6. The pixels go into shared memory that is not written again. The decoded picture is freed. [`shm_buffer`]

systemd counts the unit as started when every monitor that was there at the start has its picture and Hyprland has taken it. [`Ready`]

The file is not watched. To show a new picture, restart the unit with `systemctl --user restart deskshell-wallpaper`.

### Limits

| What | Limit | Code |
| --- | --- | --- |
| File | 64 MiB, and it must be a normal file | [`read_regular`] |
| Picture | 40 megapixels, 16384 pixels on a side. Read from the header, before the pixels are decoded. | [`MAX_PIXELS`] |
| Memory for one scaling | 768 MiB, computed before it starts | [`fill_bytes`] |

## When a monitor changes

| Change | What happens | Code |
| --- | --- | --- |
| A monitor is added | It gets a layer. A buffer of its size is used again if there is one. | [`Buffers::acquire`] |
| A monitor is removed | Its layer goes. The last two buffers without a monitor are kept, so a monitor that is turned off and on again gets its picture without a new decode. | [`Buffers::release`] |
| The size or the scale changes | A buffer of the new size is drawn. The old one stays on the screen until then. | [`Model::drew`] |
| The monitor gets another mode, but the layer keeps its size | The same buffer is sent once more, because Hyprland sends a new scale only after that. | [`mode_done`] |

## When something fails

A plain dark gray, `#111111`, takes the place of a picture that cannot be shown.

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The file is missing, broken or over a limit | The file is not read again until the unit restarts. Outputs with a finished buffer keep it. | Gray, and a warning in the journal |
| The decoder panics | The panic is caught and counts as a broken file. | Gray, and a warning in the journal |
| The scaling for one output needs too much memory | Only this output gets the gray. | Gray on one monitor |
| No shared memory can be made | The output keeps what it shows. It is tried again when its size changes. | The old picture, or Hyprland's own background |
| The connection to Hyprland is lost | The process ends with an error, and systemd starts it again after 1 s. | Hyprland's own background for a moment |

[`path`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/picture.rs#L34 "fn path_in("
[`add_output`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/client.rs#L219 "fn add_output("
[`pixel_size`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/geometry.rs#L32 "pub fn pixel_size("
[`content`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/client.rs#L360 "fn content("
[`crop`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/geometry.rs#L44 "pub fn crop("
[`box_step`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/geometry.rs#L89 "pub fn box_step("
[`shm_buffer`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/client.rs#L488 "fn shm_buffer("
[`Ready`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/model.rs#L216 "pub struct Ready {"
[`read_regular`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/picture.rs#L135 "fn read_regular("
[`MAX_PIXELS`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/picture.rs#L20 "const MAX_PIXELS"
[`fill_bytes`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/geometry.rs#L114 "pub fn fill_bytes("
[`Buffers::acquire`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/model.rs#L138 "pub fn acquire("
[`Buffers::release`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/model.rs#L176 "pub fn release("
[`Model::drew`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/model.rs#L322 "pub fn drew("
[`mode_done`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-wallpaper/src/model.rs#L104 "pub fn mode_done("
