# Hyprland connection

deskshell keeps a copy of Hyprland's monitors, workspaces and windows in memory. It reads the lists once, and then follows Hyprland's events. The same code sends commands to Hyprland, for example to focus a window.

Describes v0.9.3. The code is in `crates/hypr`. [All pages](README.md)

## What runs where

![Hyprland has two sockets. The store in deskshell reads events from the event socket and asks for lists on the request socket. It writes the state, which the bar and the panels draw, and sends notices, which for example the keyboard layout module reads. The client sends the commands of the bar and the panels to the request socket. The idle, lock and greeter processes have a client of their own.](img/hyprland.svg)

The sockets are `.socket2.sock` for events and `.socket.sock` for questions and commands. Both are in `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE`. [`Paths`]

## How the copy stays right

The order of the first steps matters, because windows can open and close while deskshell reads the lists.

1. Connect to the event socket. From here on, Hyprland's events wait in it. [`connect_and_sync`]
2. Ask for monitors, workspaces, windows, the active workspace, the active window and the input devices, all in one request. Hyprland answers it in one go, so the answers fit together. [`SNAPSHOT`]
3. Replace the whole copy with the answer.
4. Read the events that waited, and then each new one. [`listen`]

An event that is older than the answer does no harm. It only writes a value that Hyprland corrects with a later event, or it causes one more request. [`apply`]

## What an event does

| Event | Effect |
| --- | --- |
| Focus goes to another monitor, a window gets a new title, the keyboard layout changes | The new value is written into the copy. No request. |
| Focus goes to another window or workspace | The new value is written at once. The window list or the monitor list is asked again, because more in it changes. |
| A window opens, closes, moves, floats, is pinned or goes fullscreen. A workspace or monitor comes, goes or changes. The config is reloaded. | The lists that can have changed are asked again. |
| A window wants attention, a layer opens or closes | Only a notice. The copy does not change. |
| Any other event, or a line that cannot be read | Ignored |

### Asking again

One user action often sends several events. So the store waits 30 ms after the first of them, and then asks for all changed lists in one request. More events do not make this wait longer. [`DEBOUNCE`] [`mark`]

One such request runs at a time, and events are still read meanwhile. If an event writes a new title or a new focused monitor during the request, the answer can hold the old value. Then that list is asked once more. [`patched_lists`]

Hyprland sends no event when two windows swap places, when a window gets a new size, or when a drag ends. The parts that need exact places, such as the overview, ask for a new window list themselves. `deskshell windows refresh` does the same for a key bind. [`Store::refresh`]

### State and notices

Readers get the copy in two ways. The state always holds the newest value, so a slow reader skips the values in between. Notices are for things that happen once, such as a closed window. They come one by one. [`State`] [`Notice`]

## Questions and commands

Hyprland answers one request on each connection and then closes it. So each request opens its own connection. Connecting, writing and reading may each take 2 s. [`Client::request`] [`DEFAULT_TIMEOUT`]

| Kind | Used for | A good answer |
| --- | --- | --- |
| Question [`json`] | Lists, options, whether the session is locked, how long a closed layer fades out | JSON with the expected fields |
| Dispatch [`dispatch`] | Focus a window, change the workspace, turn the displays off | `ok` |
| Config change [`eval`] | Set variable refresh rate | `ok` |
| Reload [`reload`] | Read the config again after HDR is switched | `ok` |
| Batch [`batch`] | Several of these at once. Hyprland does nothing else in between. | One answer for each part |

Commands that must keep their order go out from one task, and each waits for the answer to the one before. [`dispatches`]

The night light program hyprsunset has a socket of its own in the same folder. A request to it may take 1 s in all. [`Sunset`]

## Reconnect

| Connected | Lost | Trying |
| --- | --- | --- |
| Events come in. | The last copy stays. The bar still shows it. | All steps from above, with a new event socket and a new copy. |
| Ends when the event socket closes, or when a request for lists fails. | Waits 100 ms. | After each failure the wait doubles, up to 5 s. |

After each connect the store sends the notice `Synced`. A module that follows notices then knows that it can have missed some, and reads what it needs again. [`run`] [`BACKOFF_MAX`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The event socket closes | The store connects again, as above. | The bar can be old for a moment |
| Hyprland does not answer a request for lists in time | It counts as a lost connection. The store starts from the first step. | The bar can be old until Hyprland answers |
| Hyprland refuses a command, or does not answer it | The command is not sent again. The next one in the row still goes out. | Nothing happens. The reason is in the journal. |
| A batch gives more or fewer answers than parts | The whole batch counts as failed, so no answer is taken for another one. | As for a refused command |
| A reader of notices is more than 64 behind | It loses the oldest ones and is told so. The keyboard layout module then reads everything again. The others go on with the next notice. | For example, an urgent mark in the bar can be missing |
| Hyprland cuts a long event in the middle of a character | The broken end becomes a replacement sign. The connection stays. | The end of a very long title is wrong until the next window list |
| `HYPRLAND_INSTANCE_SIGNATURE` is not set | The shell runs without a store and drops all commands. | No workspaces and no windows in the bar |

[`Paths`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L61 "Self { request: dir.join(\".socket.sock\")"
[`connect_and_sync`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L215 "let stream = client.connect_events().await?;"
[`SNAPSHOT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L24 "const SNAPSHOT: [&str; 6]"
[`listen`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L346 "async fn listen("
[`apply`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L421 "Events only set fields or mark lists dirty"
[`DEBOUNCE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L19 "const DEBOUNCE"
[`mark`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L401 "fn mark(dirty"
[`patched_lists`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L413 "fn patched_lists("
[`Store::refresh`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L91 "pub fn refresh(&self)"
[`State`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L28 "pub struct State {"
[`Notice`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L41 "pub enum Notice {"
[`Client::request`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L92 "pub async fn request("
[`DEFAULT_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L15 "pub const DEFAULT_TIMEOUT"
[`json`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L107 "pub async fn json<T"
[`dispatch`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L114 "pub async fn dispatch("
[`eval`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L119 "pub async fn eval("
[`reload`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L124 "pub async fn reload("
[`batch`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/ipc.rs#L130 "pub async fn batch("
[`dispatches`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell.rs#L2513 "fn dispatches(&self, lua: Vec<String>"
[`Sunset`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/sunset.rs#L166 "pub struct Sunset {"
[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L174 "async fn run("
[`BACKOFF_MAX`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/hypr/src/store.rs#L21 "const BACKOFF_MAX"
