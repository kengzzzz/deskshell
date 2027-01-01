# Commands and IPC

A key bind or a script controls the running shell with `deskshell ipc TARGET FUNCTION`, for example `deskshell ipc launcher toggle`. The command connects to a socket of the shell, sends one call, prints the answer and exits.

Describes v0.9.0. The code is in `crates/ipc`, `crates/deskshell/src/cli.rs`, `crates/deskshell/src/lib.rs`, `crates/deskshell/src/panels.rs`. [All pages](README.md)

## What runs where

![Hyprland runs deskshell ipc for a key bind. This process, and also the lock screen and the share picker, send a call to deskshell.sock. In the shell, the server reads the call and puts it in a queue for the UI loop. The UI loop opens a panel or asks a service, and its answer goes back the same way.](img/ipc.svg)

The server reads calls beside the shell loop, so a slow or silent caller does not hold up the UI. The shell loop takes the calls one at a time, in the order they were read.

## One call

Each connection carries one call and one answer. A call is a version number, the target, the function and the arguments, each with its length in front. So an argument can hold spaces, line breaks and any text. [`request_frame`]

|  | Step | If it fails | Code |
| --- | --- | --- | --- |
| 1 | The command looks up the target, the function and the number of arguments in its table | Exit code 2, no connection is made | [`ipc_command`] |
| 2 | It connects to `$XDG_RUNTIME_DIR/deskshell.sock`, for 2 s at most | The shell counts as not running | [`connect`] |
| 3 | The shell checks that the caller is the same user | The connection is closed | [`serve`] |
| 4 | It reads the call, within 1 s and up to 1 MiB | The connection is closed when the call is late. A call that is too large gets an error. | [`read_request`] |
| 5 | It checks the call against its own table. After an update, the command can be newer than the running shell. | An error that names the problem | [`handle`] |
| 6 | The call waits in a queue of 64 for the shell loop | An error when the time limit ends | [`QUEUE`] |
| 7 | The shell loop runs it. A call whose caller already got a time-out is skipped, so a late “toggle” does not open a panel by surprise. |  | [`route`] |
| 8 | The answer goes back. It is nothing, true or false, or a text. | An error if the type is wrong | [`handle`][handle-2] |

Only one shell can own the socket. It holds a lock on `deskshell.sock.lock` as long as it runs. With this lock, a socket file that is already there must be from a shell that has ended, so it is replaced. [`Server::bind`]

## The targets

`deskshell ipc show` prints the whole table and does not need a running shell. [`TARGETS`]

| Target | Functions |
| --- | --- |
| `overview`, `launcher`, `clipboard`, `powermenu`, `keybindings`, `calendar`, `media`, `hub`, `quicksettings`, `notifications` | `toggle`, `show`, `hide`. The last three all open the Hub. |
| `updates` | `toggle`, `start`, `cancel` |
| `review` | `toggle`, the same panel as `updates toggle` |
| `media` | `playPause`, `pause`, `next`, `previous` |
| `hub` | `toggleKeepAwake` |
| `notifications` | `toggleDnd`, `clear`, `count` |
| `lock` | `lock`, `isLocked` |
| `screenshot` | `area`, `full`, `pick` for a color |
| `sharepicker` | `pick`, used by the screen share dialog and by `deskshell record` |
| `display` | `toggleHdr`, `toggleVrr`, `toggleNightLight` |
| `cpupower` | `cycle`, `details`, `set MODE` |
| `isolation` | `toggle`, `on`, `off` |
| `status`, `windows`, `clipboard` | `refreshUpdates`, `refresh`, `copyEpoch`. Mostly for scripts and other parts of deskshell. |

One panel is open at a time, and opening another closes it. A panel opens on the monitor that has the focus in Hyprland. [`Manager::command`] [`choose_output`]

## Time limits

The command waits at least 1 s longer than the shell, so it normally gets the shell's own error. `--timeout MS` sets another time for the command. [`default_timeout`]

| Call | The shell answers within | Why |
| --- | --- | --- |
| Most calls | 2 s | They only start something |
| `lock lock` | 22 s | The answer comes when the screen is really locked |
| `updates cancel` | 12 s | The install must confirm the stop |
| `sharepicker pick`, `screenshot pick` | 300 s | A person chooses |

The two `pick` calls also end when the caller goes away, and the picker closes. All other calls go on without their caller. [`cancel_on_hangup`] [`handler_timeout`]

## Commands without the socket

Some commands must work when the shell is not running. They talk to systemd and not to the shell.

- `deskshell lock` starts the lock unit and waits until the screen is locked. If that fails, it exits with 1. [`lock`]
- `deskshell restart` clears a failed state of the shell's unit and restarts it. It does not wait. [`restart`]
- `deskshell session` and `deskshell launch` start the session and the apps. See [Session start](session.md).

A wrong word after `deskshell` prints the usage and exits with 2. It never starts a second shell. [`parse_shell_args`]

## When something fails

Errors go to stderr. A key bind has no terminal, so there the user only sees that nothing happens.

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The target, the function or the number of arguments is wrong | The command stops before it connects. | “Target not found.” or a similar line, exit code 2 |
| The shell does not run | The connection fails at once. | “No running instances for …”, exit code 1 |
| The shell hangs | The server gives up at the time limit. When the shell loop goes on, it skips the call. | “The shell did not answer within 2000 ms.”, exit code 1 |
| The lock does not come up | `lock lock` and `deskshell lock` fail. A script that waits for them does not see a false lock. | The reason, exit code 1 |
| A second shell is started | It finds the lock file held and exits. The first one goes on. | “deskshell is already running” |
| The shell was killed | The old socket file stays until the next start, which replaces it. | Calls fail until then |
| A panel cannot open, for example because an auth prompt has the keyboard or no media player runs | The call still succeeds, because the shell took it. | The panel stays closed. The command prints nothing, exit code 0. |

[`request_frame`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/wire.rs#L33 "pub(crate) fn request_frame("
[`ipc_command`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/cli.rs#L59 "let command = match Command::parse("
[`connect`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/client.rs#L62 "pub fn connect(path"
[`serve`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/server.rs#L192 "Ok(cred) if cred.uid() == uid"
[`read_request`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/server.rs#L240 "async fn read_request("
[`handle`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/server.rs#L268 "let command = match Command::parse("
[`QUEUE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/server.rs#L106 "mpsc::channel(QUEUE)"
[`route`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panels.rs#L180 "pub fn route(cancelled"
[handle-2]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/server.rs#L311 "let got = reply.kind();"
[`Server::bind`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/server.rs#L79 "pub fn bind(path"
[`TARGETS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/table.rs#L28 "pub static TARGETS"
[`Manager::command`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panels.rs#L294 "pub fn command("
[`choose_output`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panels.rs#L244 "pub fn choose_output<'a>("
[`default_timeout`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/cli.rs#L78 "pub(crate) fn default_timeout("
[`cancel_on_hangup`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/table.rs#L389 "pub fn cancel_on_hangup("
[`handler_timeout`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/ipc/src/table.rs#L376 "pub fn handler_timeout("
[`lock`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/unit_cmd.rs#L20 "pub fn lock(args"
[`restart`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/unit_cmd.rs#L34 "pub fn restart(args"
[`parse_shell_args`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/lib.rs#L123 "fn parse_shell_args("
