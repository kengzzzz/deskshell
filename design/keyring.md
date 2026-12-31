# Keyring prompt

Programs store passwords in the keyring, and the keyring itself has a password. When it has to be unlocked, the shell asks for that password. With a YubiKey it can also get the password from a file that only the key can decrypt. The same prompt asks for the passphrases and card PINs of GnuPG.

Describes v0.9.1. The code is in `crates/keyring` and `crates/deskshell/src/auth/keyring`. [All pages](README.md)

## What runs where

![gnome-keyring asks the prompter in the deskshell process for a password over the session bus and gets an encrypted answer. The prompter gives the texts to the prompt surface and gets the answer. It can run gpg instead and get the password from it. gpg uses gpg-agent, which uses the YubiKey. When the card needs its PIN, gpg-agent starts pinentry, and pinentry asks the same prompter.](img/keyring.svg)

The left side goes over the session bus. pinentry can ask while a keyring request waits for the YubiKey, so the prompter must be able to serve both.

The prompter owns the name `org.gnome.keyring.SystemPrompter`, which gnome-keyring and pinentry call. It has a bus connection of its own, so a slow caller does not hold up the notifications. [`spawn`] It serves only programs of the same user. [`same_user`]

## One request

| Waiting | Its turn | Round | Stopped |
| --- | --- | --- | --- |
| The caller began, and another request is open. | The prompter tells the caller to go on. | The caller asks for a password or a yes. | The caller is done. |
| Requests wait in the order they came. | Nothing is on screen yet. A caller that only looks whether a prompter exists stops here. | The prompt shows. After a wrong password the caller starts a new round with a warning. | The prompt closes, and the next request gets its turn. |

A caller can have its turn with no prompt open. Maybe it never asked, or it took an answer and went quiet. After 60 s in that state it loses the turn, but only when another request needs it. The prompter tells the caller that its prompt is over, and the caller can begin again. An open prompt has no time limit, because the user may still be typing. [`turn_ends`]

The password goes over the bus encrypted. For each request both sides agree on a new key first, in the format of GNOME's prompt library. [`Exchange::send`]

Each prompt has a token. It holds the caller, its request, the round, and a number that grows with every prompt. An answer carries the token of the prompt it was typed for. If another prompt is on screen by then, the answer is dropped. [`command`] The same is true for the text in the fields.

The prompt shows the texts that the caller sends, each cut to 4096 bytes. [`MAX_PROMPT_TEXT`]

## The YubiKey

The folder `keyring-yubikey` in the user's data folder holds the keyring password, encrypted with GnuPG, in one file per card. A small config file next to them names the cards and the keyring. The shell only reads these files. [`read_settings`]

The prompt offers the card only when every check in this table passes. [`perform`]

|  | Check | Why |
| --- | --- | --- |
| 1 | The caller wants a password, and not a new one | The file holds the password that exists |
| 2 | No other request waits for the card | There is one wait at a time |
| 3 | The caller is the program that owns `org.freedesktop.secrets` | The file holds the password of the keyring. It is no answer for pinentry. |
| 4 | The text of the request names the keyring from the config file | There can be more than one keyring |

The first round tries the card at once. After a warning the prompt shows the password field and a “Use YubiKey” button instead. So a file with an old password is not tried again and again. The table shows the steps of a try. [`use_yubikey`]

|  | Step | Limit | Code |
| --- | --- | --- | --- |
| 1 | The request is put aside, and another one can have its turn |  |  |
| 2 | `gpg` names the card that is plugged in. It must be in the config file. | 20 s | [`card_fingerprint`] |
| 3 | `gpg` decrypts the file of that card. The user types the card PIN if the card asks for it, and touches the key. | 180 s | [`DECRYPT_TIMEOUT`] |
| 4 | `gpg` must report that this card's key was used and that the file is unchanged |  | [`verified`] |
| 5 | The password goes to the caller, after the prompt for the card PIN is gone |  | [`next_ready`] |

Step 1 is needed because of the card PIN. `gpg-agent` asks for it through pinentry, and pinentry calls this same prompter. If the first request kept its turn, the two would wait for each other forever.

The password from the file never reaches the prompt on screen. While the card works, the prompt shows only a ring and “Waiting for your YubiKey…”. When the key blinks, the text changes to “Touch your YubiKey now”. This comes from the [touch detection for GnuPG](touch.md). [`footer`]

## The form

| The caller asks for | What the prompt shows | When it can be sent |
| --- | --- | --- |
| A password | One field | The field is not empty |
| A new password | Two fields | Both are the same. Both may be empty, which means no password. |
| A yes | The text and the buttons | Always |

The caller can add a switch with a text of its own. It can also set the text of the buttons. [`can_submit`]

“Use password” ends the wait for the card and brings the password field back. It is also on the prompt for the card PIN. Cancel tells the caller no. During the wait, both stop `gpg` at once.

The prompt shares the keyboard rules with the sheet for [admin prompts](polkit.md#prompts-take-turns). One prompt is on screen at a time, and buttons, Enter and Esc work only after it was shown for 400 ms.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| No card, or one that is not in the config file | The request goes on with a password [`NO_CARD_WARNING`] | The password field, and “No configured YubiKey is connected” |
| `gpg` fails, is missing or takes too long | The same [`FAILED_WARNING`] | The password field, and “YubiKey unlock failed or was cancelled” |
| The password is wrong | The caller starts a new round with a warning [`asks_again`] | The field shakes and shows the warning |
| The caller does not take an answer within 5 s | Its request ends, the next one gets its turn [`CALL_TIMEOUT`] | The prompt closes |
| The caller has its turn, but opens no prompt or goes quiet after an answer | After 60 s it loses the turn if another request needs it [`TURN_TIMEOUT`] | Nothing, or “Checking…” after an answer. Then the next prompt shows. |
| The caller ends | Its request ends, and `gpg` is stopped [`vanished`] | The prompt closes |
| Another program owns the bus name | The shell waits until that program leaves | The prompt of the other program |
| The shell does not run | The bus starts the prompt program of GNOME's library, if it is installed | A window of that program |
| The bus connection breaks | All requests end. The shell connects again after 1 s, then waits twice as long each time, up to 30 s. [`LAST_RETRY`] | The prompt closes |

[`spawn`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/auth/keyring/service.rs#L170 "pub fn spawn(config: Config)"
[`same_user`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/prompter.rs#L70 "async fn same_user(&self, sender"
[`turn_ends`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L610 "fn turn_ends(&self)"
[`Exchange::send`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/exchange.rs#L109 "pub fn send(&self, secret: Option"
[`command`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L705 "fn command(&mut self, command: Command) {"
[`MAX_PROMPT_TEXT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L36 "pub const MAX_PROMPT_TEXT: usize"
[`read_settings`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/auth/keyring/service.rs#L266 "pub fn read_settings(dir: &Path)"
[`perform`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L528 "let yubikey = kind == Kind::Password"
[`use_yubikey`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L780 "fn use_yubikey(&mut self) {"
[`card_fingerprint`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/yubikey.rs#L96 "fn card_fingerprint(status: &[u8])"
[`DECRYPT_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/lib.rs#L24 "pub const DECRYPT_TIMEOUT: Duration"
[`verified`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/yubikey.rs#L111 "fn verified(status: &[u8]"
[`next_ready`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L647 "fn next_ready(&mut self) {"
[`footer`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/auth/keyring/view.rs#L397 "\"Touch your YubiKey now\""
[`can_submit`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/auth/keyring/view.rs#L138 "pub fn can_submit(&self, state: &State)"
[`NO_CARD_WARNING`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/lib.rs#L27 "pub const NO_CARD_WARNING"
[`FAILED_WARNING`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/lib.rs#L25 "pub const FAILED_WARNING"
[`asks_again`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/auth/keyring/view.rs#L464 "fn asks_again(prompt: &Prompt, submitted"
[`CALL_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/lib.rs#L20 "pub const CALL_TIMEOUT: Duration"
[`TURN_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/lib.rs#L21 "pub const TURN_TIMEOUT: Duration"
[`vanished`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L630 "fn vanished(&mut self, name: &str) {"
[`LAST_RETRY`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/keyring/src/service.rs#L34 "const LAST_RETRY: Duration"
