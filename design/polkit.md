# Admin prompts

When a program needs admin rights, polkit asks the desktop to check the user. The shell is the polkit agent of the session. It shows a sheet under the bar, takes the PIN, and passes it to polkit's own helper, which does the check.

Describes v0.9.3. The code is in `crates/polkit`, `crates/deskshell/src/auth` and `crates/deskshell/src/shell/auth_link`. [All pages](README.md)

## What runs where

![A program asks polkitd for an action. polkitd calls the agent task in the deskshell process and gets its reply. The agent gives its state to the sheet and gets the PIN or a cancel back. A touch reader tells the sheet that the key waits. The agent sends the user, the cookie and the PIN to the polkit helper, which runs as root, and gets prompts and the result. The helper calls PAM and reports a success to polkitd itself.](img/polkit.svg)

The shell never decides. The helper checks the PIN and the key, and tells polkitd about a success itself. The reply of the agent only ends the request.

The agent starts with the shell. In the background it registers with polkitd for the login session of the user, so a slow polkitd does not hold up the shell. One try takes 5 s at most, and a failed one is repeated until it works. [`register`] The agent takes calls only from the process that owns polkit's name on the system bus. Any other caller gets an error. [`is_polkitd`]

## One request

| Waiting | Starting | Prompt | Checking |
| --- | --- | --- | --- |
| Another request is open. | The helper starts for one user and one request. | PAM asks a question. | The PIN is with the helper. |
| Requests wait in the order they came. | A PIN that is sent now waits for the prompt. | One prompt takes one PIN. | A success ends the request. After a failure it starts again. |

polkitd names the accounts that may answer. The agent picks one of them, in this order. [`select`]

|  | polkitd offers | The agent picks |
| --- | --- | --- |
| 1 | The user of the session | That user |
| 2 | Only other users | The first one |
| 3 | Only groups | Nobody. The request fails. |

The agent connects to the helper's socket in `/run/polkit`. If that fails, it starts the helper program itself. The PIN and the cookie, which is polkit's secret name for the request, go through the socket or the pipe. They are never program arguments. [`Conversation::start`]

What happens after a failure depends on whether a PIN was sent. [`conversation_failed`]

| The helper fails | What the agent does | Why |
| --- | --- | --- |
| After a PIN was sent | Starts a new round of the same request | The user can try again |
| Before a PIN was sent | Cancels the request, and the shell posts a notification | The key is most likely not plugged in. A new round fails the same way, and each one counts as a failed try. |

Each PIN and each cancel names its request. A PIN also names its round and its prompt. If one of these is over, the agent drops the command. So a late key press cannot answer the next request. [`respond`]

A PIN can have 510 bytes at most and no line break, because the helper reads one line of that length. [`MAX_RESPONSE`]

## The sheet

The sheet shows the text that polkit sent for the action, and one of these steps. [`stage`]

| Step | When | What the user sees |
| --- | --- | --- |
| PIN | No PIN was sent for the open prompt | The PIN field. After a failed round the title is “That didn't work”. |
| Checking | The PIN was sent, the key does not wait | “Checking PIN…”, or “Authorizing…” after the touch |
| Touch | The PIN was sent, the key waits for a touch | “Touch your YubiKey” with a ring |

The sheet knows about the touch from the [touch reader](touch.md#fido-requests), not from PAM. If the key cannot be read, the touch step shows as soon as the PIN was sent. While the sheet is open, the separate card for touches stays away.

The shell reads the failed tries of the user when the sheet opens, and then every 2 s. During a lockout the field takes no PIN and shows when the lockout ends. Cancel still works. [`FAILLOCK_POLL`] The rules for this are the same as [on the lock](unlock.md#lockout).

The field is emptied when the PIN is sent, when the sheet opens or closes, and when another request takes the sheet. [`observe`]

The user cancels with Esc or the Cancel button. A request ends with one cancel, more presses do nothing. [`outcome`] If the program that asked goes away, polkitd cancels the request, and the sheet closes.

## Prompts take turns

Three prompts take the keyboard. They are this sheet, the [panel of the updates](updates.md#the-panel) and the [keyring prompt](keyring.md). One of them is on screen at a time. The others wait in the order they came. [`queue_keyboard_surfaces`] An update asks in its panel, which opens for this if it is closed. The same rules hold there. Only when the panel goes away during the PIN, the same sheet as this one asks in its place. [`host`]

A prompt can come up while the user types somewhere else, or right after another prompt. So a key press may be meant for something else. These rules keep it from answering a prompt that nobody has read. [`ready_from`]

| Rule | What it does |
| --- | --- |
| Not in the first 400 ms | Buttons, Enter and Esc do nothing until the request was on screen for 400 ms. Typed characters already go into the field. |
| Not under the lock | A prompt that opens under the [lock screen](lock.md) waits. The 400 ms start at the unlock. |
| One press, one action | A key that is held down acts once. It has to be released first. |

The Cancel button of the touch step also waits 400 ms, because it appears where the send button was. [`CANCEL_WAIT`]

## The keyboard

A prompt opens on the monitor that has the focus, and holds the keyboard until it closes. Hyprland can give the keyboard to another window or layer in some cases, so the shell guards it. [`auth_refuses_panel`]

| Case | What happens |
| --- | --- |
| The user opens a panel or a tray menu | It stays closed. A panel that is already open can be closed, but not the panel of the updates while it asks for the PIN. |
| A program asks to share the screen | It gets a cancel at once |
| A screenshot selection | It does not start, or it is cancelled |
| A layer closes and takes the keyboard with it, or the session unlocks | The prompt asks for the keyboard every 50 ms, 10 times at most |
| The prompt has no keyboard for 300 ms | Its field says “Click here to type” |

The limit of 10 is there for another program that wants the keyboard too. Without it, the two could take it from each other forever. The prompt gets its tries back after it had the keyboard for 1 s. [`step`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The agent cannot register, at the start or after polkitd came back | It tries again after 1 s, then waits twice as long each time, up to 30 s. [`LAST_RETRY`] | No sheet opens until a try works |
| polkitd does not answer a registration within 5 s | The try failed, but polkitd may have taken it. So the agent unregisters before the next try. [`ask_polkitd`] A request that arrives before that shows that polkitd took it, and no other try follows. [`incoming`] | The same |
| The system bus does not answer at the start within 5 s | The shell runs without an agent until it restarts [`POLKIT_START`]<br>[`start`] | No sheet opens |
| polkitd stops | All requests are cancelled. When polkitd is back, the agent registers again. [`owner_changed`] | The sheet closes |
| The helper fails before a PIN was sent | The request is cancelled [`failure_post`] | “Authentication failed” with the reason from PAM, or “Is the security key plugged in?” |
| The helper does not take the PIN within 1 s | The request is cancelled [`RESPONSE_TIMEOUT`] | “Authentication failed” |
| The files with the failed tries cannot be read | The sheet knows of no lockout. PAM still checks it. | The normal field |
| The monitor with the prompt goes away | The prompt opens again on another one [`auth_output_removed`] | The prompt, with what was typed. After the panel of the updates it is the sheet, and its field is empty. |
| The shell is stopped | All requests are cancelled, and the agent unregisters | The sheet closes |

[`incoming`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L323 "fn incoming("
[`register`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L248 "async fn register("
[`is_polkitd`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L319 "fn is_polkitd(&self, sender"
[`select`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/identity.rs#L62 "pub(crate) fn select(offered"
[`Conversation::start`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/helper.rs#L67 "let mut child = Command::new(program)"
[`conversation_failed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L551 "async fn conversation_failed(&mut self) {"
[`respond`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L450 "async fn respond(&mut self, cookie"
[`MAX_RESPONSE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/lib.rs#L23 "pub const MAX_RESPONSE"
[`stage`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/polkit.rs#L161 "pub fn stage(&self, touch: &TouchState)"
[`FAILLOCK_POLL`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/mod.rs#L39 "pub const FAILLOCK_POLL"
[`observe`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/sheet.rs#L282 "fn observe(&mut self, source: Source) {"
[`outcome`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/polkit.rs#L198 "pub fn outcome(&mut self, outcome: Outcome)"
[`queue_keyboard_surfaces`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/mod.rs#L724 "fn queue_keyboard_surfaces(&mut self) {"
[`ready_from`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/mod.rs#L265 "fn ready_from(&self, token: u64)"
[`CANCEL_WAIT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/sheet.rs#L30 "const CANCEL_WAIT: Duration"
[`host`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/auth_link.rs#L121 "pub(super) fn host(&self)"
[`auth_refuses_panel`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/auth_link.rs#L429 "pub(super) fn auth_refuses_panel("
[`step`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/auth_link/claim.rs#L191 "pub(super) fn step(&mut self, has: bool)"
[`LAST_RETRY`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L26 "const LAST_RETRY: Duration"
[`ask_polkitd`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L283 "async fn ask_polkitd("
[`POLKIT_START`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/mod.rs#L41 "pub const POLKIT_START: Duration"
[`start`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/polkit.rs#L25 "pub async fn start(user: String)"
[`owner_changed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/agent.rs#L684 "async fn owner_changed("
[`failure_post`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/auth/polkit.rs#L252 "pub fn failure_post("
[`RESPONSE_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/polkit/src/lib.rs#L25 "pub const RESPONSE_TIMEOUT"
[`auth_output_removed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/auth_link.rs#L618 "pub(super) fn auth_output_removed(&mut self"
