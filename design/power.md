# Power profiles and CPU

The Hub sets one of three CPU modes. While a Steam game runs, the shell switches to Performance, and on some CPUs it keeps other programs away from the best cores.

Describes v0.8.0. The code is in `crates/system/src/cpufreq.rs`, `crates/system/src/boost.rs`, `crates/system/src/isolation.rs`, `packaging/udev`. [All pages](README.md)

## What runs where

![The shell loop sends mode picks and the isolation switch to two tasks in the shell process. A game scan on its own thread reads the process list every two seconds and tells both tasks whether a game runs. The power task writes the CPU mode to the kernel's cpufreq files. The isolation task asks the user's systemd and the system's systemd to limit CPUs.](img/power.svg)

All of this runs as the user. The mode and the isolation do not depend on each other. The buttons are on the [Hub page](hub.md).

## The three modes

A mode is a pair of two kernel settings, the governor and the energy preference (EPP). When the live pair is none of these three, the shell calls it “Custom”.

| Mode | Governor | EPP |
| --- | --- | --- |
| Eco | `powersave` | `power` |
| Balanced | `powersave` | `balance_performance` |
| Performance | `performance` | `performance` |

### Setting a mode

1. The driver must be `amd-pstate-epp`. With any other driver nothing is written. [`DRIVER`]
2. The shell lists the policies that have at least one CPU online. [`policies`]
3. It writes the governor of all policies, and then the EPP of all. In the other order the kernel would refuse some values. [`Sysfs::apply`]
4. When all writes worked, the mode is saved in `$XDG_STATE_HOME/cpu-power-mode`. [`STATE_FILE`] The next start of the shell sets it again.
5. The shell reads the files again and shows what they say. [`change`]

### Why no root is needed

No helper runs as root for this. A udev rule gives the group `deskshell-power` the right to write the two files of each CPU. [`70-deskshell-cpu-power.rules`] The package makes the group, and the user must be a member of it. [`deskshell.conf`]

## The game boost

While a Steam game runs, the CPU mode is Performance. The shell looks through the process list every 2 s. [`INTERVAL`] A process is a game when both of these are true. [`game`]

1. Its name is `reaper`, the program that Steam starts around each game.
2. Its arguments have `SteamLaunch` followed by `AppId=`. [`steam_launch`]

A game with `GAME_CPU_BOOST=0` in its environment gets no boost. [`opted_out`] The shell cannot read the environment of another user's game, so that game always gets it.

| No game | Boosted | Ended |
| --- | --- | --- |
| The mode is the one that the user picked. | The mode is Performance. The shell keeps the earlier mode in memory. The saved mode in the file does not change. | The user's pick holds as long as a game runs. |
| When a game starts, it goes to Boosted. | When the last game ends, the earlier mode returns. When the user picks a mode, it goes to Ended. | When the last game ends, it goes to No game, and the pick stays. |

The earlier mode returns only when it was Eco or Balanced and the live mode is still Performance. [`Boost::scan`] So a change that another program made is not undone.

User picks and boost changes go through one queue. A scan that ran while the mode changed decides nothing, because it can have read the old mode. [`Power::run`]

## Core isolation

Some CPUs have one group of cores with a much larger L3 cache, and games run best there. Isolation keeps everything else off these cores. The shell finds the largest L3 cache in `/sys`. When there is no single largest one, the Hub has no switch for isolation. [`Split::read`]

The limit is systemd's `AllowedCPUs`, and it is set on two slices. `app.slice` of the user holds the apps, and `system-docker.slice` is for a machine that runs Docker there. [`Limit::limit`] Docker is limited only after the apps were.

| What happens | Isolation | Code |
| --- | --- | --- |
| The user presses the switch | On or off | [`wanted`] |
| A second user starts a Steam game | On | [`Switch::game`] |
| The last game of that user ends | As it was before the game | The same |
| The desktop user starts a game | No change, because that game runs in `app.slice` too | [`Games.other_user`] |
| The shell stops | Off, both limits are removed | [`stop`] |
| The shell starts | A limit that a crash left behind is removed | [`Job::Probe`] |

### Checking and undoing

systemd can accept a limit that the kernel does not apply. So the shell reads the CPUs that are really in use, up to 10 times, 20 ms apart. [`settled`] If they are wrong, it removes the limit again and says that isolation failed.

A limit that somebody else set on a slice stays as it is. [`foreign`] One change may take 5 s. When a limit cannot be removed, the shell tries again after 1 s, then waits longer each time up to 1 minute.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The user is not in the group, or the udev rule did not run | The mode does not change and is not saved. | A toast with the command that applies the rule |
| The CPU has another frequency driver | The same. | A toast that names the driver |
| The mode file cannot be written | The mode changes. | A toast that the mode will not survive a restart |
| The process list cannot be read | The game state holds until a scan works. | No change |
| The user's systemd may not limit CPUs | Nothing is limited. It needs `Delegate=cpuset` on the user manager. [`delegated`] | A gray switch, and a toast after a press |
| Docker runs in another slice, or a polkit rule for its slice is missing | The apps are limited, Docker is not. | The toast after a press says so |

[`DRIVER`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/cpufreq.rs#L10 "pub const DRIVER"
[`policies`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/cpufreq.rs#L188 "fn policies(&self)"
[`Sysfs::apply`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/cpufreq.rs#L233 "All governors go first"
[`STATE_FILE`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/cpufreq.rs#L11 "pub const STATE_FILE"
[`change`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/cpufreq.rs#L315 "fn change(freq"
[`70-deskshell-cpu-power.rules`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/packaging/udev/70-deskshell-cpu-power.rules#L12 "RUN+=\"/usr/bin/chgrp deskshell-power $sys$devpath/cpufreq/scaling_governor\""
[`deskshell.conf`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/packaging/sysusers/deskshell.conf#L2 "g deskshell-power"
[`INTERVAL`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/boost.rs#L15 "pub const INTERVAL"
[`game`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/boost.rs#L151 "fn game(proc_root"
[`steam_launch`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/boost.rs#L214 "fn steam_launch("
[`opted_out`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/boost.rs#L225 "fn opted_out("
[`Boost::scan`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/boost.rs#L271 "(Phase::Boosted { before }, false) => {"
[`Power::run`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/service.rs#L703 "actions.busy() || scan_changes != changes"
[`Split::read`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L152 "pub fn read(sys_root: &Path)"
[`Limit::limit`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L343 "async fn limit(&self)"
[`wanted`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L651 "fn wanted(&self"
[`Switch::game`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L224 "pub fn game(&mut self, game: bool)"
[`Games.other_user`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/boost.rs#L81 "games.other_user |="
[`stop`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L782 "async fn stop(mut self)"
[`Job::Probe`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L584 "part.clear(Job::Probe)"
[`settled`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L454 "async fn settled("
[`foreign`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L406 "fn foreign(&self"
[`delegated`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/system/src/isolation.rs#L303 "async fn delegated(&self)"
