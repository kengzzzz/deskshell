# Second user bridge

A second user of the PC can run apps, such as games, on the same desktop. `deskshell-bridge` connects the two users. It carries windows, program starts, notifications, game shortcuts, a tray item and the game that is shown in Discord. Each of these is its own process, and most need only one direction.

Describes v0.8.0. The code is in `crates/deskshell-bridge`. [All pages](README.md)

## What runs where

![Six rows, each with a desktop user side and a second user side. Windows of the second user's programs go through a socket to Hyprland. The launcher starts programs through run and launchd. notify-forward sends notification text to notify-recv, which shows toasts. sync-shortcuts reads Steam's shortcut files and writes launcher entries. tray sees if Steam runs and adds an item to the bar. presence sees which game runs and tells Discord.](img/bridge.svg)

The blue boxes are `deskshell-bridge` processes, named after the subcommand. The package has no units for them. The user sets them up, because user ids and paths are different on each PC, and the program has no default for any of them. [`USAGE`]

## The bridges

| Bridge | What passes | What is left out | Code |
| --- | --- | --- | --- |
| `wayland` | The Wayland connection of the second user's apps, so their windows, keyboard and mouse. Hyprland itself serves the socket, so it knows which clients come from it. | Hyprland decides which Wayland protocols such a client sees. `deskshell-bridge globals` lists them. | [`wayland::serve`] |
| `run`, `launchd` | A command and its arguments. Back come the exit code and, on request, the output. | The environment of the desktop user | [`launch::handle`] |
| `notify-forward`, `notify-recv` | App name, title and text | Icon, picture, buttons, urgency and all other hints | [`notify::show`] |
| `sync-shortcuts` | The Steam number and the name of each game | The command, the icon path and all other lines of the file | [`shortcuts::parse`] |
| `tray` | If a process with the name `steam` runs | Everything else, also Steam's own tray menu | [`steam_running`] |
| `presence` | The Steam number of the running game and its start time | See [Game presence](presence.md) | [`running_games`] |

The two sides of a socket talk in one simple format. The number of fields comes first, then each field with its length. The reader has a limit for the number of fields and for the size, and checks it before it reads a field. [`read_fields`]

## Start a program

`deskshell-bridge run --socket PATH -- COMMAND` starts a program as the second user.

1. `run` connects and asks the kernel which user is on the other end. It must be the user who owns the socket file. [`check_peer`]
2. `launchd` gets the socket from systemd. It asks the kernel too, and accepts only the user id that it was started with. Others get no answer.
3. It reads the command, with at most 512 arguments and 256 KiB. [`MAX_REQUEST`]
4. It starts the program with `systemd-run --user`. So the program gets its own unit, the environment of the second user, and that user's home as its folder.
5. The answer goes back.

|  | Without `--wait` | With `--wait` |
| --- | --- | --- |
| For | Apps. `xwayland-satellite` is started first, so X11 apps work. | Commands with a result |
| The answer comes | When systemd has the start job, in at most 5 s | When the command ends, without a time limit |
| Output | Not shown | Shown, up to 1 MiB each for output and errors. Control characters are written as text, so the output cannot change the terminal. `--raw` turns that off. [`printable`] |

## A notification from the second user

`notify-forward` is the notification server on the session bus of the second user. It sends the text on. `notify-recv` checks it again, because it does not rely on the other side.

| # | Step in `notify-recv` | Otherwise |
| --- | --- | --- |
| 1 | The sender is the user id that is allowed. | Refused, with a line in the journal |
| 2 | The whole message comes within 5 s and has three fields. [`read_note`] | Dropped |
| 3 | Control characters are taken out. Then the text is cut to 32 characters for the app name, 120 for the title and 500 for the body. [`MAX_APP`] |  |
| 4 | Markup is changed so that it shows as text. [`styled`] |  |
| 5 | There were fewer than 5 notifications in the last 10 s. This is checked again right before each one is shown. [`Rate::allow`] | Dropped, with a line in the journal |
| 6 | The app name gets a prefix, so the user sees that it is from the second user. |  |

## Steam shortcuts and tray

### Shortcuts

When Steam of the second user makes a desktop shortcut for a game, `sync-shortcuts` makes a launcher entry for the desktop user from it. The new entry starts the game through `run`.

- It reads only regular files inside the home of the second user. A link that leads out of it is an error. [`open_source`]
- The number must have only digits. The name keeps letters, digits and a few signs, and at most 60 characters. [`clean_name`]
- A game that already has an entry of the desktop user is skipped.
- An entry that it made earlier is removed when the shortcut is gone.
- With more than 4096 files, 1024 games or 4 MiB it stops and changes nothing. [`MAX_ENTRIES`]

### Tray

While Steam of the second user runs, the bar shows a tray item for it. The menu always has the same entries, which are open Steam, library, store, friends, settings and exit. A click sends the command through the launch socket. If two starts still wait for an answer, further clicks are dropped. [`MENU`] [`MAX_LAUNCHES`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The launcher does not take the connection, or does not answer, in 5 s | `run` gives up with an error. [`frame::connect`] | The program does not start |
| The program ends at once, for example because it is not installed | The reason is in the journal of the second user. `run` only passes on the exit code of `systemd-run`. | Without `--wait`, no message |
| `notify-recv` does not run | `notify-forward` logs it. The app is told that all is well. | No notification |
| The notification server does not answer in 5 s | That notification is dropped, and the next one is tried. | One notification is missing |
| The session bus or Hyprland closes the connection | The bridge that uses it ends with an error, so its unit can start it again. Without `wayland`, Hyprland takes no new clients on that socket. | That bridge does not work until then |
| deskshell restarts | `tray` sees a new tray watcher and registers again. | The item is back after about 2 s |
| The home of the second user cannot be opened, or there are too many shortcuts | `sync-shortcuts` ends with an error before it changes anything. | The old entries stay |

[`USAGE`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/cli.rs#L6 "pub const USAGE"
[`wayland::serve`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/wayland.rs#L53 "let context = manager.create_listener("
[`launch::handle`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/launch.rs#L126 "fn handle(mut stream"
[`notify::show`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/notify.rs#L248 "async fn show(conn"
[`shortcuts::parse`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/shortcuts.rs#L208 "fn parse(text: &str) -> Option<(u32, String)>"
[`steam_running`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/tray.rs#L237 "pub fn steam_running("
[`running_games`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L62 "pub fn running_games("
[`read_fields`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/frame.rs#L26 "pub fn read_fields("
[`check_peer`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/launch.rs#L86 "fn check_peer("
[`MAX_REQUEST`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/launch.rs#L22 "pub const MAX_REQUEST"
[`printable`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/frame.rs#L122 "pub fn printable("
[`read_note`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/notify.rs#L229 "fn read_note("
[`MAX_APP`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/notify.rs#L22 "pub const MAX_APP"
[`styled`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/notify.rs#L296 "fn styled(s: &str"
[`Rate::allow`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/notify.rs#L215 "fn allow(&mut self"
[`open_source`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/shortcuts.rs#L120 "fn open_source("
[`clean_name`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/shortcuts.rs#L227 "fn clean_name("
[`MAX_ENTRIES`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/shortcuts.rs#L19 "pub const MAX_ENTRIES"
[`MENU`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/tray.rs#L24 "pub const MENU"
[`MAX_LAUNCHES`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/tray.rs#L21 "pub const MAX_LAUNCHES"
[`frame::connect`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/frame.rs#L52 "pub fn connect(path"
