# Game presence

Discord of the desktop user cannot see the games that a second user plays on the same desktop. `deskshell-bridge presence` finds the running Steam game of the second user and tells Discord, so the profile shows it as usual.

Describes v0.8.0. The code is in `crates/deskshell-bridge/src/presence.rs`. The other bridges are on [Second user bridge](bridge.md). [All pages](README.md)

## What runs where

![The loop of the presence process looks at the second user's processes in /proc every 2 seconds. It reads the game list from a cache file and tells Discord the game and its start time over a socket. When the list is needed, a separate thread fetches it from discord.com and writes the cache file.](img/presence.svg)

The process runs as the desktop user and only reads from the second user. It takes two numbers, which are the Steam id of the game and the time when it started. [`running_games`]

## Which game is shown

Steam starts each game under a small process with the name `reaper`. It lives as long as the game, and its command line has the Steam id. Every 2 s the loop looks at all processes and checks:

1. The process belongs to the second user, whose id is given at the start. Its folder in `/proc` is opened once, and everything is read through it, so two processes with the same number cannot be mixed up. [`reaper`]
2. Its name is `reaper`. [`reaper_start`]
3. Its arguments are `SteamLaunch`, an `AppId=` with only digits, `--`, and the game. [`steam_app_id`]
4. The Steam id is in Discord's game list.
5. Discord did not refuse this game in the last minute.

Of the games that are left, the oldest one is shown. It stays until it ends, also when another game starts. [`step`]

Discord gets its own id for the game from the list, and the start time. It knows the name itself. The start time comes from the process, so the play time is right also after a restart of Discord or of the bridge.

## The connection to Discord

Discord listens on a socket `discord-ipc-0` to `discord-ipc-9`. The bridge takes the first one that answers. One connection is for one game, because Discord ties the game to the connection. [`connect`]

| No game | Connect | Shown | Refused |
| --- | --- | --- | --- |
| There is no connection. | Say which game, wait until Discord is ready, send the start time, and wait for the answer. | Every 2 s it checks whether the game still runs and whether Discord sent something. Pings are answered. | The game is left alone. Another game can be shown. |
| Ends when a known game runs. | 5 s to connect, then 5 s for the rest. | Ends when the game ends or Discord closes. | 1 min |

When the game ends, the bridge closes the connection. [`service`] [`Setup`]

## The game list

Discord has a public list of the games that it knows, with their Steam ids. The bridge keeps only pairs of numbers from it, Steam id and Discord id, in a cache file. [`parse_detectable`]

- It is fetched only while games run and none of them is in the cache, and only if there is no cache or it is at least 24 h old. [`may_fetch`]
- The fetch may take 60 s and read 64 MiB. It has its own thread, so the loop goes on. [`LIST_CAP`]
- The cache is written to a new file and then renamed. A cache with one bad line, or without its last line end, is not used at all. [`load_cache`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| Discord does not run | The bridge tries again every 2 s and logs it once. | The game shows soon after Discord starts |
| Discord refuses the game or does not answer in time | That game waits 1 min. [`cool_down`] | The game is not shown until then |
| Discord closes the connection | The bridge connects again in the same round. If the connection was shorter than 1 min two times in a row, the game waits 1 min. | The game is back after about 2 s |
| The list cannot be fetched | The next try is after 1 min, if it is still needed. | A new game is not shown until then |
| The game is not in Discord's list | Nothing is sent. | The game is not shown |
| A process ends while it is read | It counts as no game. | Nothing |

[`running_games`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L62 "pub fn running_games("
[`reaper`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L111 "fn reaper(dir"
[`reaper_start`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L144 "pub fn reaper_start("
[`steam_app_id`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L159 "pub fn steam_app_id("
[`step`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L638 "A running game keeps its session"
[`connect`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L424 "fn connect(dir"
[`service`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L686 "fn service(&mut self)"
[`Setup`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L441 "struct Setup<'a>"
[`parse_detectable`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L196 "pub fn parse_detectable("
[`may_fetch`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L734 "fn may_fetch("
[`LIST_CAP`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L36 "const LIST_CAP"
[`load_cache`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L264 "pub fn load_cache("
[`cool_down`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell-bridge/src/presence.rs#L710 "fn cool_down("
