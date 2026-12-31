# Media and volume

The shell follows media players, the sound devices and their volume, and the sound that plays. Three services do this. They do not depend on each other, so when one fails the other two go on.

Describes v0.9.2. The code is in `crates/media`, `crates/deskshell/src/panel/media`, `crates/deskshell/src/shell/media.rs`, `crates/deskshell/src/bar/media.rs`. [All pages](README.md)

## What runs where

![Media players on the session bus talk to the MPRIS service. The sound server talks to the audio service and sends sound to the spectrum service. All three are tasks in the shell process and give their state to the shell loop, which draws the media pill, the media panel, the Hub sliders and the volume popup, and sends commands back.](img/media.svg)

The services know nothing about the screen. They publish their state, and the shell loop reads the latest one. The Hub has its [own page](hub.md), and so have [sounds](sounds.md) and the [microphone dot](in-use.md).

## Which player is shown

One player is the active one. The pill, the top part of the panel and the `deskshell ipc media` commands all use it. A player that starts to play does not take this place by itself.

| What happens | Active player | Code |
| --- | --- | --- |
| The first player answers | That player, playing or not | [`reconcile`] |
| Another player appears or starts to play | No change | [`derive`] |
| The user clicks a player in the panel | That player | [`Task::select`] |
| The active player quits | The first in the list that plays, or else the first in the list | [`Task::remove`] |
| The last player quits | None. The pill goes away, the panel closes and the spectrum stops | [`can_open`]<br>[`wants_spectrum`] |

### How a player is followed

Players are the names under `org.mpris.MediaPlayer2` on the session bus. A new one is shown only after the read of its player properties worked, and a call to a player may take 5 s at most. Each player is read in its own task, so one that hangs does not hold up the others. [`publish_if_ready`] [`CALL_TIMEOUT`]

A signal and an older reply can cross on the way. Each property has a count that goes up with every signal, and a reply that was asked for before the last signal is ignored. [`on_fetched`]

A command goes out only when the player says that it can do it, for example `CanPause` together with `CanControl`. Play and pause go out as `Play` or `Pause`, chosen by the last known status. [`can_toggle_playing`]

### The position

MPRIS sends no signal while a track moves on. So the service keeps the last position, the time it was read and the speed, and the panel works out the current one from these. [`position_at`] It draws once a second, only while it is open and the player plays. The position is read again when the panel opens and when the track or the status changes. A jump in the player sends its own signal.

A drag on the slider sends `SetPosition` with the track's id. A player that gives no valid id gets `Seek` with the distance instead. [`set_position`] A live stream has no slider and shows a “LIVE” label.

## Volume and devices

The service speaks the PulseAudio protocol, which PipeWire also offers. It follows the default output and the default input, and the lists of both. Monitors of outputs are not listed as inputs. A volume change from the bar, the Hub or another app goes through these steps:

1. A wheel step is 5%. The target is kept between 0 and 100%. [`set_volume`]
2. All channels are scaled by the same factor, so the balance stays. [`scale_volume`]
3. The shell shows the new value at once and sends it to the server.
4. Until the server confirmed the last change, its replies do not change the shown volume and mute. Then the device is read again. [`hold_back`] [`end_write`] So the slider does not jump back while it moves.
5. When the volume or mute of a default device changed, the volume popup shows for 1.8 s, whoever changed it. A switch to another default device shows none. [`publish_default`]

## The spectrum

The bars in the pill show the sound of the default output, from all apps and not only from the active player.

| Off | Recording | Asleep |
| --- | --- | --- |
| No player is there. The service has no connection to the sound server. | Reads the default output's monitor at 48 kHz and makes 60 frames a second. Each frame has 16 bars from 50 Hz to 10 kHz. | Sends no frames, so the bar does not redraw. |
| Starts with the first player. | After 2 s of silence, or of no data, it sends one empty frame. | The next sound wakes it up. |

The stream names the monitor and forbids the server to move it. If the server answers with any other source, or still moves the stream, the connection is closed and no sound from it reaches the bars. So the spectrum never records a microphone. [`record_stream`] [`WrongSource`] A new default output starts a new recording.

Loud sound lowers the sensitivity by 2% per frame, and other sound raises it slowly, so the bars fill the pill at any volume. [`Analyser::compute`] The pill has 8 bars, each the higher one of two neighbors, rounded to a whole pixel. The bar redraws only when one of them changes. [`sync_spectrum`]

While a fullscreen window covers the bar on every monitor, the recording goes on, but the shell loop takes no frames. [`spectrum_frames`]

## Cover art

The player gives a URL, and the shell loads the picture from a file or over HTTP. PNG, JPEG and SVG work. The pill and the panel load it separately, off the UI thread, each in its own size.

Any app can be a player and can name any path. So only regular files are read, and 32 MiB at most. [`read_regular`]

|  | Pill | Panel |
| --- | --- | --- |
| Time limit for HTTP | 10 s | 15 s |
| Largest download | 8 MiB | 32 MiB |
| Kept in memory | The active player's art | The art of all players and the last 8 others |
| Code | [`load_art`] | [`art::load`]<br>[`CAPACITY`] |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| A new player gives no answer in 5 s | It is left out until it registers its name on the bus again. | The player is missing |
| A known player hangs | Its own calls give up after 5 s. The other players go on. | Old data for that player |
| The session bus is not there at the shell's start | No players until the shell starts again. | No media pill |
| The sound server goes away | The service connects again after 200 ms, then waits longer each time up to 5 s. Commands in between are dropped. | The volume sliders are off and the bars are flat until it is back |
| The recording for the spectrum fails | It starts again after 2 s, as long as a player is there. | Flat bars |
| A picture does not load | It is not tried again for the same URL as long as that URL is in use. | A note symbol in its place |

[`reconcile`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L646 "fn reconcile(players"
[`derive`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L661 "fn derive(players: &mut Players"
[`Task::select`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L553 "fn select(&mut self"
[`Task::remove`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L229 "fn remove(&mut self, bus_name"
[`can_open`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/panel/media/mod.rs#L45 "pub fn can_open"
[`wants_spectrum`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/bar/media.rs#L108 "pub fn wants_spectrum"
[`publish_if_ready`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L473 "fn publish_if_ready"
[`CALL_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L24 "const CALL_TIMEOUT"
[`on_fetched`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L431 "fn on_fetched"
[`can_toggle_playing`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/model.rs#L96 "pub fn can_toggle_playing"
[`position_at`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/model.rs#L100 "pub fn position_at"
[`set_position`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/mpris/service.rs#L566 "fn set_position(&mut self"
[`set_volume`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/audio/service.rs#L333 "async fn set_volume("
[`scale_volume`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/audio/service.rs#L695 "pub(crate) fn scale_volume"
[`hold_back`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/audio/service.rs#L471 "fn hold_back("
[`end_write`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/audio/service.rs#L457 "fn end_write("
[`publish_default`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/audio/service.rs#L553 "fn publish_default("
[`record_stream`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/spectrum/service.rs#L262 "fn record_stream("
[`WrongSource`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/spectrum/service.rs#L80 "WrongSource(String)"
[`Analyser::compute`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/spectrum/analyser.rs#L193 "fn compute(&mut self"
[`sync_spectrum`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/bar/media.rs#L91 "pub fn sync_spectrum"
[`spectrum_frames`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/shell/bars.rs#L235 "fn spectrum_frames("
[`read_regular`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/ui/src/image.rs#L98 "pub fn read_regular"
[`load_art`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/bar/media.rs#L142 "pub fn load_art"
[`art::load`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/panel/media/art.rs#L92 "pub fn load(url: &str)"
[`CAPACITY`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/panel/media/art.rs#L22 "pub const CAPACITY"
