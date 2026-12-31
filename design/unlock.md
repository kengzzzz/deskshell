# PIN and key check

The lock screen checks the PIN and the security key through PAM. Each try runs in a small process of its own, called `deskshell-pam`. So a try that waits for a touch can be ended at any time, and PAM modules never run inside the lock.

Describes v0.8.0. The code is in `crates/auth`, `crates/deskshell-pam`, `crates/deskshell-lock/src/attempt.rs`. [All pages](README.md)

## What runs where

![Inside the lock process, the PIN field gives keys to the PIN flow. Polls read the key state and the failed tries from the faillock files. A touch reader follows the input devices of the key. The flow starts one attempt task for each try, which sends the PIN to a deskshell-pam process and gets prompts and the result back. That process calls PAM, which talks to the security key and writes failures to the faillock files.](img/unlock.svg)

The PIN flow has no clock and does no input or output. It takes one event and answers with the actions to do. That makes every path testable without a key.

## One try

| Idle | Key check | PAM | Unlocked |
| --- | --- | --- | --- |
| Characters go into the PIN, 63 at most. | Enter takes the PIN out of the field and looks for the key once more. | A `deskshell-pam` process runs. Its first prompt gets the PIN. | PAM reported success. |
| Only while a key is plugged in and the account is not locked out. | Without a key the PIN is dropped, and PAM does not start. | Any failure leads back to Idle, with a message. | The lock still confirms how the process ended, then unlocks. |

The key check comes first for a reason. If PAM runs without a key, `pam_faillock` counts it as a failed try, and three of those lock the account. [`key_checked`]

These events end a try. An event of an older try has the wrong number and is ignored. [`worker`]

| Event | What happens | Code |
| --- | --- | --- |
| PAM reports a failure | Back to Idle. The number of tries left is read again. | [`fail`] |
| PAM asks a second question | The process is killed, the try fails. The PIN answers one prompt only. | [`Prompt`] |
| 45 s pass without a result | The process is killed, the try fails. | [`ATTEMPT_TIMEOUT`] |
| The process ends without a result | The try fails. | [`run`] |
| PAM reports success | The checks of the next table run. | [`Worker::check`] |

A success counts only when all of these hold:

|  | Check | If not |
| --- | --- | --- |
| 1 | The result message says success | The try fails |
| 2 | The process ends within 2 s | It is killed, the try fails |
| 3 | It sent nothing after the result | The try fails |
| 4 | Its exit status is 0 | The try fails |

So a process that crashes after a success does not unlock. [`fail_closed`] What the lock does with a confirmed success is on the [lock page](lock.md#the-unlock).

The lock holds the PIN in one block of memory. It asks the kernel to keep that block out of swap, and overwrites it after use. [`PinBuffer`]

## What the field shows

The first line that is true decides the view. [`view`]

|  | State | View |
| --- | --- | --- |
| 1 | The account is locked out | The time until the lockout ends |
| 2 | A try runs, and the key waits for a touch | “Touch your YubiKey” with a ring |
| 3 | A try runs | “Checking…”, the field takes no keys |
| 4 | No key is plugged in | “Insert your YubiKey”, the field takes no keys |
| 5 | The field has characters | One dot per character |
| 6 | The last try failed | “That didn't work, try again”, with the tries left |
| 7 | None of these | The empty field |

Whether the key waits for a touch is read from the key itself, in the replies that the kernel passes to every reader of the device. If the device cannot be read, a PAM message with the word “touch” switches the view instead. [`fido_waiting`] The reader is described on the page about [key touch prompts](touch.md#fido-requests).

## The pipe

`deskshell-pam` takes one argument, the PAM service. The lock uses `login`. The user is always the one who runs it. The process gets a nearly empty environment and no open files besides its input, output and error output. [`Worker::spawn`]

Lock and process talk in frames. A frame is one letter, the length in 4 bytes, then the content, 4096 bytes at most. [`MAX_PAYLOAD`]

| Letter | Direction | Meaning |
| --- | --- | --- |
| `P` | To the lock | PAM asks a question, for example for the PIN |
| `I` | To the lock | PAM has a message, for example to touch the key |
| `E` | To the lock | PAM has an error message |
| `D` | To the lock | The result, which is a success, or a code and a text |
| `A` | To the process | The answer to the last question |
| `X` | To the process | Give up on the question. The lock does not use it, it ends the process instead. |

The order matters when a try is ended early. The lock first kills the process and only then closes the pipe. A process that saw the pipe close while PAM waits for a PIN would report an error to PAM, and `pam_faillock` would count a try that the user did not make. [`Worker::kill`]

If the lock itself dies before the PIN was sent, the process ends at once without going back into PAM, for the same reason. After the PIN was sent, PAM runs to its end and the try counts. [`leave`]

## Lockout

PAM alone decides whether an account is locked out. The lock only reads the same files to show it. It reads the limits from `/etc/security/faillock.conf` and the failed tries from the user's file in `/run/faillock`. [`evaluate`]

| Setting | Default | Meaning |
| --- | --- | --- |
| `deny` | 3 | This many failures lock the account. With 0 it never locks. |
| `fail_interval` | 900 s | Only failures within this time of the latest one count |
| `unlock_time` | 600 s | How long the lockout lasts after the latest failure. With 0 or `never` it does not end by itself. |

During a lockout the field takes no keys, and a half typed PIN is cleared. When the time is over, all tries are back.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The key is pulled before Enter | The PIN is cleared. No try counts. | “Insert your YubiKey” |
| Nobody touches the key | PAM or the 45 s limit ends the try. | The message for a wrong try |
| `deskshell-pam` crashes or cannot start | The try fails. The next one starts a new process. | The message for a wrong try |
| The process reports success but does not end cleanly | It counts as a failure. | The message for a wrong try |
| The faillock files cannot be read | The lock does not know about lockouts. PAM still enforces them. | No count of the tries left, and a right PIN that fails during a lockout |
| The key's device cannot be read | PAM's own message starts the touch view. | The ring, as usual |

[`key_checked`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/flow.rs#L217 "fn key_checked(&mut self"
[`worker`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/flow.rs#L235 "fn worker(&mut self, attempt"
[`fail`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/flow.rs#L264 "fn fail(&mut self, kill"
[`Prompt`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/flow.rs#L244 "ToParent::Prompt { .. } => match pin.take() {"
[`ATTEMPT_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/flow.rs#L10 "pub const ATTEMPT_TIMEOUT"
[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-lock/src/attempt.rs#L157 "the worker ended without a result"
[`Worker::check`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/worker/handle.rs#L223 "async fn check(&mut self)"
[`fail_closed`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/worker/handle.rs#L261 "fn fail_closed(raw: &Outcome"
[`PinBuffer`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/pin.rs#L13 "pub struct PinBuffer {"
[`view`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/flow.rs#L137 "pub fn view(&self) -> View {"
[`fido_waiting`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/touch/mod.rs#L103 "pub fn fido_waiting("
[`Worker::spawn`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/worker/handle.rs#L66 "pub fn spawn(program: &Path"
[`MAX_PAYLOAD`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/worker/protocol.rs#L10 "pub const MAX_PAYLOAD"
[`Worker::kill`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/worker/handle.rs#L163 "pub async fn kill(&mut self) {"
[`leave`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-pam/src/conv.rs#L164 "fn leave() -> !"
[`evaluate`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/auth/src/faillock.rs#L216 "pub fn evaluate(config"
