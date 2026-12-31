# Theme and widgets

The shell, the lock and the greeter are built from the same colors, fonts and widgets. One crate has all of them. It builds on iced, and changes iced where a desktop shell needs something else. It must draw no frame without a reason, follow one setting for motion, and show Thai text correctly.

Describes v0.8.0. The code is in `crates/ui`. [All pages](README.md)

## What runs where

![In the deskshell daemon, the theme-watch thread sees changes of theme.toml and sends the parsed theme to the main thread. The theme gives colours and fonts to the widgets, and its scale to the motion state. Hyprland's animation switch also sets the motion state, which the widgets read. Worker threads read image files and give the pixels to the widgets. The widgets draw the surfaces. The lock is another process and reads theme.toml once at its start.](img/toolkit.svg)

The widgets are a library, so each process has its own copy of this. The shell follows the theme file while it runs. The [lock](lock.md) reads it at its start. The [greeter](greeter.md) runs before any user is logged in and always uses the default theme.

## The theme file

The file is `deskshell/theme.toml` in `$XDG_CONFIG_HOME`, or in `~/.config` when that is not set. It holds only what the user changes. [`The example`] lists every key with its default.

| Table | What it sets | Values |
| --- | --- | --- |
| `colors` | Glass, text, border and accent colors, and one pair each for success, warning and danger | `#rrggbb`, or `#aarrggbb` with the transparency first |
| `fonts` | The families for the interface, for Thai, and for text with a fixed width | A family name |
| `sizes` | Bar, panel, text and icon sizes | Logical pixels, 0 to 100000 |
| `icons` | The icon theme for app icons | A theme name |
| `motion` | How long every transition takes | 0 to 100, where 1 is normal |

### A save while the shell runs

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | The thread watches the folder of the file. When the file is a link, it also watches the folder of the target. | Many editors write a new file and rename it over the old one. A watch on the file itself would stay on the old one. | [`arm`] |
| 2 | It waits until nothing changed for 100 ms, or for 1 s in total. | One save can make many events. They cause one reload. | [`SETTLE`] |
| 3 | It reads the whole file and starts from the defaults, not from the current theme. | A key that the user removed goes back to its default. | [`parse`] |
| 4 | A theme equal to the last one ends here. | A new comment in the file must not redraw anything. | [`reload`] |
| 5 | The main thread takes the new theme, moves the bar and an open panel to their new places, and draws every surface. | A theme can change sizes as well as colors. | [`apply`] |

## Motion

Most widgets do not choose their own time. They take one of five lengths, so the same kind of change takes the same time everywhere.

| Name | Length | Used for |
| --- | --- | --- |
| [`QUICK`] | 90 ms | A hover or a press that fades out, the text caret |
| [`SHORT`] | 140 ms | A new color, a switch |
| [`ENTER`] | 180 ms | Something that comes, such as a list item or a toast |
| [`EXIT`] | 120 ms | Something that goes |
| [`TRAVEL`] | 220 ms | A page that slides, a new cover in the media panel |

| Tween | Spring | Wheel |
| --- | --- | --- |
| Goes to a target in a fixed time. | For a value whose target changes while it moves, such as the cards of the overview. | One step of the mouse wheel moves a list 72 px in 300 ms. |
| A new target starts from the value it has, with the full time. | It keeps its speed at each new target. | A new step starts from where the list is. |

- **One setting.** `scale` multiplies the length of every transition. With 0, everything is at its target at once. In the shell, Hyprland's `animations:enabled` turns motion off too. Loops that show waiting, and delays, keep their time. [`length`]
- **No frames at rest.** A widget asks for the next frame only while something in it moves. A panel in which nothing changes draws nothing.
- **Real time, not frames.** A motion starts at the moment of its change. A surface that is covered gets no frames, and shows the end when its frames come back. [`clock::now`]
- **Items that go.** An item that was removed stays in the list while it shrinks, but takes no input. [`Leaving`] remembers its place, and [`Presence`] draws it.

## Fonts, text and input

IBM Plex Sans, IBM Plex Sans Thai Looped and Material Symbols Rounded are inside the program, so it needs no font packages. Only the font with a fixed width comes from the system. [`fonts`]

- **Icons are text.** An icon is a word, such as `search`, in the symbol font. The font replaces the word by one picture. [`icon`]
- **Thai has its own font.** A text is cut into runs, and each Thai run names the Thai family. Otherwise the text engine would choose a font itself. [`thai_runs`]
- **Thai marks stay visible.** They reach above and below the line. A line that is too long is cut only on the left and right. [`clip_x`]

The [`text input`] is a copy of the one in iced, with these changes:

| Change | Why |
| --- | --- |
| The caret does not blink. It slides to its new place in 90 ms. | A field with the focus draws nothing while nobody types. |
| The owner sees every key first and can take it. | A list under a search field moves with the arrow keys, while letters go into the field. |
| A field can keep the focus. | A panel with one field needs no click before typing. |
| Places come from the drawn glyphs. | A Thai letter with its marks is one step for the caret and for a click. |
| In a PIN field, the digit row types digits in every keyboard layout. | The dots do not show a wrong character. |
| In a secret field, a held key types once, only Backspace, Delete and the arrows repeat, and copy and cut do nothing. | When the compositor is slow, a short press can look like a held key. |

## Images

Icons, notification pictures and covers come from files that other programs choose. So [`load`] runs on a worker thread, has limits, and gives iced only finished pixels.

iced sends a new picture to the GPU in the background and does not draw again when it is there. [`Picture`] sends it before the frame that shows it, so no frame has a hole.

| Limit | Value | Code |
| --- | --- | --- |
| Formats | PNG, JPEG and SVG. PNG and JPEG are known by their first bytes, SVG by the file name. | [`detect`] |
| File | A normal file of at most 32 MiB. A device or a pipe is refused. | [`read_regular`] |
| PNG or JPEG picture | At most 8192 pixels on a side. It is made smaller when it does not fit the size that the widget asks for. | [`raster`] |
| Cache of a panel | 32 MiB unless the panel sets another limit. The picture that was drawn longest ago goes first. | [`evict`] |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| No theme file, or it is deleted | The defaults count. The thread waits for the file, or for its folder. | The default look. |
| A key or table with an unknown name | It is skipped. The log has its name, line and column. | The rest of the file works. |
| A bad value, or bad TOML | The whole file is refused. The log has the line and column. | The shell keeps the current theme. At a start, it takes the defaults. |
| The watch cannot start | The log has a warning. The theme that was read at the start stays. | A change shows after the next start of the shell. |
| An image cannot be read | The widget gets an error in place of a picture. | Most places show a symbol or a fallback icon. |
| An image decoder panics | The panic is caught and counts as an image that cannot be read. [`catch_zone`] | The same as above. The shell goes on. |

[`The example`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/theme.example.toml#L3 "# Copy this file to"
[`arm`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/theme/watch.rs#L240 "fn arm(&mut self) {"
[`SETTLE`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/theme/watch.rs#L23 "const SETTLE: Duration"
[`parse`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/theme.rs#L237 "pub fn parse(text: &str)"
[`reload`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/theme/watch.rs#L313 "fn reload(&mut self) -> Option<Update> {"
[`apply`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/theme/watch.rs#L35 "pub fn apply(self, current: &mut Theme)"
[`QUICK`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/anim/motion.rs#L8 "pub const QUICK: Duration"
[`SHORT`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/anim/motion.rs#L9 "pub const SHORT: Duration"
[`ENTER`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/anim/motion.rs#L10 "pub const ENTER: Duration"
[`EXIT`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/anim/motion.rs#L11 "pub const EXIT: Duration"
[`TRAVEL`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/anim/motion.rs#L12 "pub const TRAVEL: Duration"
[`length`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/anim/motion.rs#L54 "pub fn length(length: Duration) -> Duration {"
[`clock::now`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/anim/clock.rs#L12 "pub fn now() -> Instant {"
[`Leaving`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/leaving.rs#L34 "pub fn push(&mut self, key: K, item: T"
[`Presence`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/presence/mod.rs#L31 "pub struct Presence<'a, K, Message> {"
[`fonts`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/fonts.rs#L49 "pub fn all() -> &'static"
[`icon`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/icon.rs#L21 "pub fn icon(name: &str) -> Icon<'_> {"
[`thai_runs`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/text.rs#L78 "pub fn thai_runs(content: &str)"
[`clip_x`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/clip.rs#L14 "pub fn clip_x<"
[`text input`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/text_input/mod.rs#L64 "pub struct TextInput<'a, Message, Renderer = iced::Renderer>"
[`load`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/image.rs#L90 "pub fn load(path: &Path, size: u32)"
[`Picture`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/picture.rs#L14 "pub struct Picture<'a, Message> {"
[`detect`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/image.rs#L69 "pub fn detect(path: &Path, bytes: &[u8])"
[`read_regular`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/image.rs#L98 "pub fn read_regular("
[`raster`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/image.rs#L151 "fn raster("
[`evict`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/image.rs#L326 "fn evict(&mut self) {"
[`catch_zone`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/zone.rs#L16 "pub fn catch_zone<R>"
