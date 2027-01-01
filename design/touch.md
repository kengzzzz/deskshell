# Key touch prompts

A YubiKey blinks when it waits for a touch, but no program says so on the screen. The shell finds out by itself and shows a small card, “Touch your YubiKey”. It works for sudo and browsers, and for GnuPG and SSH keys on the card.

Describes v0.8.0. The code is in `crates/auth/src/touch`, `crates/deskshell-gpg`, `crates/deskshell/src/auth/touch.rs`. [All pages](README.md)

## What runs where

![sudo or a browser asks the YubiKey for a touch. The kernel gives a copy of the key's replies to the FIDO reader in the deskshell process. gpg and ssh send their requests to deskshell-gpg, which passes all data to gpg-agent and back. gpg-agent talks to the YubiKey. deskshell-gpg tells the GPG reader in the deskshell process that a touch waits. Both readers report to the shell loop, which shows the touch card.](img/touch.svg)

Both ways only watch. The FIDO reader never writes to the key, and `deskshell-gpg` passes every byte on unchanged.

The key has two parts that work in different ways, so there are two ways to notice a touch. For FIDO the kernel already gives each reader of the device a copy of what the key says. For the OpenPGP card nothing says that a touch is needed. Here the shell can only see that an answer takes long.

## FIDO requests

This covers sudo and every other program that uses the FIDO part of the key. The reader goes through the raw input devices and opens those that describe themselves as FIDO. [`fido`] It opens them for reading only. A watch on `/dev` finds a key that is plugged in later. The reader has its own thread, because a device that hangs would also hang the thread that opens or closes it. [`spawn_fido`]

While the key waits, it repeats a short message. Each reply is one of three kinds. [`classify`]

| The key says | What it means | Effect |
| --- | --- | --- |
| “Touch needed” | The key waits | The wait is on for 2 s from now |
| A result | The request is done | The wait ends after 200 ms |
| Anything else | The key does something else | The same, but the time for a late touch goes on |

The 2 s cover the time between two messages. They also end the wait when a program gives up without a result. [`Wait::frame`] When the key is unplugged, the wait ends at once.

The [lock screen](unlock.md) runs the same reader in its own process, and the sheet for [admin prompts](polkit.md#the-sheet) uses the one of the shell.

## In front of gpg-agent

`gpg` and `ssh` talk to `gpg-agent` through two sockets, one for each. `deskshell-gpg` puts its own sockets in their place and passes everything on. It is a separate process, so GnuPG works the same without the shell. It serves only programs of the same user. [`relay`]

The name of the socket must never be missing, not even for a moment. `gpg` would start a second agent, and the running one ends when its socket is deleted. So the exchange uses only links and renames. [`install`]

|  | Step | Code |
| --- | --- | --- |
| 1 | Look for a key on a card in GnuPG's key folder. Without one there is nothing to do, and the process ends. | [`count_card_keys`] |
| 2 | Check that only this user can write to the folder of the sockets, and lock the folder. One `deskshell-gpg` works there at a time. | [`private_dir`] |
| 3 | Create the new socket under a name of its own | [`bind_new`] |
| 4 | Give the agent's socket a second name | [`link_backend`] |
| 5 | Rename the new socket over the public name | [`try_take_over`] |

Before each rename it checks that the files are still the ones it saw before. Later it looks every second whether the public name is still its own. If another program replaced it, that socket stays, and `deskshell-gpg` starts over.

When it stops, it renames the agent's socket back. After a crash systemd runs it once with `--restore`, which does the same. [`restore`]

## What counts as a wait

`deskshell-gpg` reads along and follows each use of a key. Only keys on a card count. GnuPG has a small file for each key, and this file says whether the key is on a card. [`is_card_key`]

| What it sees | What it does | Code |
| --- | --- | --- |
| `gpg` asks to sign or decrypt with a card key | Starts a timer of 400 ms | [`client_line`] |
| `ssh` asks for a signature with a card key. RSA, Ed25519 and the NIST curves are known. | The same | [`card_key`] |
| 400 ms pass without an answer | Reports that a touch waits | [`expire`] |
| The agent asks for the card PIN, or asks `gpg` for data | Stops the timer and takes a report back. After that the 400 ms start again. | [`apply`] |
| The answer comes, or the program goes away | The wait ends | [`apply`][apply-2] |

All uses share one queue, and only the oldest one has a timer. `gpg` is told when the PIN prompt opens, but the SSH protocol has no message for that. For SSH, `deskshell-gpg` looks every 100 ms for the PIN program that `gpg-agent` started. [`watch`]

A key that needs no touch answers fast and shows nothing. If the card needs more than 400 ms for its work, the card on the screen shows although no touch is needed.

## The card

The card is 480 pixels wide, hangs under the bar and takes no keyboard. Its second line says whether GnuPG or a security key request waits. It stays away in these cases. [`TouchPrompt::set`]

| Case | Why |
| --- | --- |
| The sheet for admin prompts is open, or the [panel of the updates](updates.md#the-panel) asks for the PIN | Both have a touch step of their own |
| The [keyring prompt](keyring.md#the-yubikey) waits for the YubiKey | That prompt says it itself |
| The wait began under the [lock screen](lock.md) | The touch is for the unlock, and the lock shows it |

Each case lasts until that wait ends, also when the sheet or the lock is gone before. A FIDO wait ends a moment after the touch, and without this rule the card would flash after each unlock.

The shell asks systemd about the lock once, when a wait begins. The card opens after the answer. If there is no answer, the session counts as unlocked. [`WaitLock::follow`] After 3 s a wait also gets a [sound](sounds.md#when-a-touch-gets-a-sound).

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| `deskshell-gpg` does not run | `gpg` and `ssh` talk to the agent directly. The shell looks for it every 5 s. [`follow_gpg`] | No card for GnuPG and SSH |
| `deskshell-gpg` crashes | systemd puts the agent's sockets back and starts it again after 200 ms | A request that runs at that moment fails |
| `gpg-agent` does not answer | `deskshell-gpg` tries again every second | No card until the agent is back |
| No key on a card is known | `deskshell-gpg` ends. It has to be started again after the first card key is added. [`run_hooked`] | No card for GnuPG and SSH |
| The tool yubikey-touch-detector is already in front of the agent | `deskshell-gpg` leaves it alone and ends | The same |
| The FIDO device cannot be opened yet | The reader waits until the rights of the file change, and tries once more after 1 s [`retry_denied`] | No card. The sheet and the lock guess the touch step. |

[`fido`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/touch/reader.rs#L394 "fn fido(&mut self, name: &str) -> bool {"
[`spawn_fido`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/touch/reader.rs#L80 "fn spawn_fido(paths: HidPaths"
[`classify`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/touch/fido.rs#L98 "pub fn classify(frame"
[`Wait::frame`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/touch/fido.rs#L126 "pub fn frame(&mut self, frame: Frame"
[`relay`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/relay.rs#L28 "pub async fn relay(client"
[`install`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/install.rs#L178 "pub async fn install("
[`count_card_keys`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/keys.rs#L62 "pub fn count_card_keys(&self)"
[`private_dir`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/install.rs#L110 "pub fn private_dir(agent_socket"
[`bind_new`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/install.rs#L349 "fn bind_new(new: &Path)"
[`link_backend`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/install.rs#L276 "fn link_backend(names: &Names, agent"
[`try_take_over`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/install.rs#L232 "fn try_take_over("
[`restore`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/install.rs#L375 "pub async fn restore(agent_socket"
[`is_card_key`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/keys.rs#L73 "pub fn is_card_key(&self, grip"
[`client_line`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/conn.rs#L39 "pub fn client_line(&mut self, line"
[`card_key`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/ssh.rs#L201 "fn card_key(keys: &Keys, head"
[`expire`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/waits.rs#L95 "pub fn expire(&mut self, now"
[`apply`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/waits.rs#L58 "Event::Block(id, block) => {"
[apply-2]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/waits.rs#L82 "Event::Finish(id) => {"
[`watch`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/pinentry.rs#L99 "pub async fn watch(pinentries"
[`TouchPrompt::set`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/auth/touch.rs#L30 "pub fn set(&mut self, touch: &TouchState"
[`WaitLock::follow`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/auth/touch.rs#L111 "pub fn follow(&mut self, waiting: bool)"
[`follow_gpg`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/touch/reader.rs#L102 "async fn follow_gpg(socket"
[`run_hooked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-gpg/src/lib.rs#L108 "match keys.count_card_keys() {"
[`retry_denied`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/touch/reader.rs#L337 "fn retry_denied(&mut self) {"
