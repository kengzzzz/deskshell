# Sounds

The shell plays a sound for two events. The first is that the UPS needs the user, the second that a security key still waits for a touch. All other events are silent.

Describes v0.9.2. The code is in `crates/media/src/sound`, `crates/deskshell/src/sounds.rs`, `crates/deskshell/src/shell/sound_link.rs`. [All pages](README.md)

## What runs where

![The touch readers and the UPS service tell the shell loop what happens. For a touch the shell loop asks the user's systemd whether the session is locked. Then it starts one task per sound, which sends the sound to the sound server.](img/sounds.svg)

The shell loop decides if a sound plays. It never waits for the sound or for the lock check, both run as tasks beside it.

## The two sounds

Both sounds are short WAV files inside the program, less than a second long.

|  | Alert | Attention |
| --- | --- | --- |
| Plays when | A UPS alarm needs the user. That is when power is out, the battery is low, the UPS stops answering during an outage, or the shell could not power off | A security key waits for a touch for 3 s |
| Do not disturb | Plays anyway, and the toast shows too | Silent |
| Session is locked | Plays | Silent |
| How often | Once for each reading of the UPS that brings alarms | Once for each wait |
| Code | [`SystemEffect::Alarm`] | [`OVERDUE`] |

### Off switch

`DESKSHELL_SOUNDS=0` in the shell's environment turns both sounds off. The toasts and the touch card stay. [`SOUNDS_ENV`] The alarms themselves are on the [UPS page](ups.md).

## When a touch gets a sound

Most touches are done in a second or two, so a sound for each one would only disturb. The sound is for a wait that the user did not see. These steps run in order, and a “no” ends them for this wait:

|  | Check | Code |
| --- | --- | --- |
| 1 | Has the key waited for 3 s? The GPG wait counts from the moment `deskshell-gpg` reports it. A FIDO wait counts from the key's first “waiting” message, and only a new such message can end the 3 s. | [`read_gpg`]<br>[`Wait::frame`] |
| 2 | Is do not disturb off, and did the wait start in an unlocked session? | [`touch_sound`] |
| 3 | Is the session still unlocked? The shell reads the state of the lock's systemd unit again. A read that fails counts as locked. | [`locked`]<br>[`unlocked`] |
| 4 | Does the key still wait after this read, and is it the newest read? | [`TouchSound::answer`] |
| 5 | Is do not disturb still off? | [`touch_sound_read`] |

### One sound per wait

GPG and FIDO waits are counted apart. When both are late, each one gets its own sound, unless they wait for the same lock check. Then one sound covers both. A wait that was silenced in step 2 stays silent, also when do not disturb goes off while the key still waits. [`TouchSound::follow`]

## How a sound plays

1. Each sound opens its own connection to the sound server and creates one stream on the default output. [`stream`]
2. It sends only as many bytes as the server asks for, until the file is sent.
3. It asks the server to report when everything was heard, then closes the connection.

The whole sound has 5 s. After that the connection is closed. [`LIMIT`]

The stream has the media role `event` and sets no volume. [`playback_stream`] So the sound server decides how loud it is. A muted output stays muted.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The sound server is down or refuses the stream | The sound is given up, with one line in the log. It is not tried again. [`play`] | The toast or the touch card, without a sound |
| The sound server hangs | The sound is given up after 5 s. The shell does not wait for it. | The same |
| The lock state cannot be read | It counts as locked. | The touch card, without a sound |
| `XDG_RUNTIME_DIR` is not set | The shell does not know the sound server's socket, so it plays nothing. | No sounds, and no volume in the bar |

[`SystemEffect::Alarm`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/shell/bars.rs#L768 "SystemEffect::Alarm { summary, body, sound } => {"
[`OVERDUE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/auth/src/touch/mod.rs#L84 "pub const OVERDUE"
[`SOUNDS_ENV`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/services.rs#L79 "pub const SOUNDS_ENV"
[`read_gpg`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/auth/src/touch/reader.rs#L137 "state.gpg_overdue = true"
[`Wait::frame`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/auth/src/touch/fido.rs#L133 "self.overdue |= now"
[`touch_sound`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/shell/sound_link.rs#L21 "let silent = self.bar.dnd()"
[`locked`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/shell/screenshot_link.rs#L157 "pub async fn locked("
[`unlocked`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/shell/screenshot_link.rs#L152 "pub fn unlocked("
[`TouchSound::answer`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/sounds.rs#L38 "pub fn answer("
[`touch_sound_read`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/shell/sound_link.rs#L36 "pub(super) fn touch_sound_read("
[`TouchSound::follow`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/deskshell/src/sounds.rs#L16 "pub fn follow("
[`stream`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/sound/mod.rs#L54 "async fn stream("
[`LIMIT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/sound/mod.rs#L15 "const LIMIT"
[`playback_stream`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/sound/mod.rs#L89 "fn playback_stream("
[`play`]: https://github.com/kengzzzz/deskshell/blob/v0.9.2/crates/media/src/sound/mod.rs#L50 "cannot play a sound"
