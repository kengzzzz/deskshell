# System stats

The Hub shows the load of the CPU, the memory and the GPU, and the batteries of wireless devices. While a game runs, a helper keeps the NVIDIA GPU busy with very small jobs.

Describes v0.9.1. The code is in `crates/system/src/stats.rs`, `crates/system/src/gpu.rs`, `crates/system/src/peripherals`, `crates/system/src/keepalive`, `crates/deskshell/src/keepalive_cmd.rs`. [All pages](README.md)

## What runs where

![Three tasks in the shell process. The stats task reads the kernel's files and the NVIDIA library while the Hub is open. The battery scan reads the kernel's battery files and asks Keychron receivers. The keepalive task starts a helper process while a game runs, and the helper sends small jobs to the GPU.](img/stats.svg)

All three tasks belong to the system service in the shell. The gauges and the battery list are on the [Hub page](hub.md).

## The gauges

| Value | How it is read | Code |
| --- | --- | --- |
| CPU load | The share of time in `/proc/stat` that the CPU was not idle, between two reads | [`cpu_percent`] |
| RAM | Total minus available memory, from `/proc/meminfo` | [`memory_percent`] |
| CPU temperature | The `Tctl` sensor of the `k10temp` driver. Without it, the first sensor of the first CPU driver that the shell knows | [`find_cpu_input`] |
| GPU load and temperature | The first GPU in NVML, NVIDIA's library | [`Nvml::start`] |

### When they are read

The first read starts when the Hub opens, and the next ones follow every 5 s. [`poll_interval`] They stop when the Hub closes. The CPU load needs two reads of `/proc/stat`, so the first value waits 200 ms for the second read. [`FIRST_WINDOW`]

With the Hub closed, the shell reads the CPU and the RAM once when it starts and after each change of the CPU mode. It does not read the GPU then. [`Sampler::sample`] NVML loads when the Hub opens for the first time, and its session ends each time the Hub closes.

## Device batteries

The Hub lists the batteries of mice, keyboards and other devices. The shell looks for them when it starts, every 5 minutes, and when the Hub opens. [`peripheral_interval`] Each scan has its own thread, because a silent device can hold it for seconds. There are two sources.

### From the kernel

The shell takes each entry in `/sys/class/power_supply` with the type `Battery` and the scope `Device`. [`supply`] The battery of a laptop does not have this scope, so it is not in the list.

### From Keychron devices

Keychron mice and receivers can tell their battery in the maker's own protocol, over a `/dev/hidraw` node. The shell writes to such a node only when all of this is true:

1. It is a USB device with Keychron's vendor number. [`Protocol::of`]
2. Its own description lists the two reports that ask for the status and carry the answer.
3. After the shell opened the node, it is still the same device. [`open_and_read`]

A receiver is first asked which mouse is connected. When the mouse is away, the shell does not ask for its battery. [`read`] Each question gets up to 3 tries of 500 ms.

### One row per device

When both sources know the same model, the Keychron answer wins, unless only the kernel has a charge. [`combine`] A connected device that does not answer keeps its last charge. [`Readings::merge`]

### The low battery toast

A connected device under 20% that is not charging gets one toast. The next one comes only after the device was charging or reached 25%. [`LowBattery::check`]

## The GPU keepalive

The NVIDIA driver can hold back the work of a game until another process sends work to the GPU. So while a Steam game runs, a helper process sends a very small job every 5 ms. [`INTERVAL`] The game is found by the same scan as for the [game boost](power.md#the-game-boost).

| Off | Running | Paused |
| --- | --- | --- |
| No game runs, and there is no helper. | The helper sends a job every 5 ms. | The helper waits and sends nothing. |
| When a game starts, it goes to Running. | When the user goes to another window, it goes to Paused. When the last game ends, it goes to Off. | When the game has the focus again, it goes to Running. When the last game ends, it goes to Off. |

The helper pauses only when the focused window surely is not a game. Such a window belongs to the desktop user, but to no game process and to no X11 server. [`Focused::paused`] When the shell cannot tell, the helper runs.

### The helper process

The helper is the same program, started as `deskshell keepalive` by the same user. One byte on its input pauses it, another resumes it. [`apply`] When the shell dies, the kernel kills the helper too. [`Helper::spawn`] A helper whose GPU loop makes no progress for 5 s ends itself. [`Watchdog::stalled`]

`DESKSHELL_GPU_KEEPALIVE=0` in the environment of the shell turns all of this off.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| There is no NVIDIA driver | NVML does not load, and the shell does not try again. | A dash in place of the GPU load |
| No CPU sensor is known | The shell looks again when the Hub opens next. | “CPU” without a temperature |
| The user may not open a Keychron node | Its battery is not read. A udev rule must give the user access. | No row for it, unless the kernel has one |
| A device does not answer | It keeps the last charge. Without one it has a row only while it charges. | The last charge |
| The helper finds no NVIDIA GPU | It exits, and the next one starts with the next game. [`EXIT_NO_GPU`] | Nothing |
| The helper fails or hangs | It starts again after 1, 2 and 4 s, and then not before the next game. A run of 1 minute gives it the three tries back. [`RESPAWNS`] | Nothing |
| The helper does not stop | It is killed after 2 s. A second helper never runs beside it. [`Helper::stop`] | Nothing |

[`cpu_percent`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/stats.rs#L41 "pub fn cpu_percent"
[`memory_percent`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/stats.rs#L51 "pub fn memory_percent"
[`find_cpu_input`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/hwmon.rs#L74 "pub fn find_cpu_input"
[`Nvml::start`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/nvml.rs#L94 "fn start(api"
[`poll_interval`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/service.rs#L61 "poll_interval: Duration::from_secs(5)"
[`FIRST_WINDOW`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/stats.rs#L12 "pub const FIRST_WINDOW"
[`Sampler::sample`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/stats.rs#L142 "if !polling {"
[`peripheral_interval`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/service.rs#L69 "peripheral_interval: Duration::from_mins(5)"
[`supply`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/peripherals/supply.rs#L30 "read(\"type\")?"
[`Protocol::of`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/peripherals/keychron.rs#L55 "pub fn of(id: HidId"
[`open_and_read`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/peripherals/keychron.rs#L322 "return Err(io::Error::other(\"the node changed\"))"
[`read`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/peripherals/keychron.rs#L129 "pub fn read(fd: BorrowedFd"
[`combine`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/peripherals/mod.rs#L69 "fn combine("
[`Readings::merge`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/peripherals/mod.rs#L112 "pub(crate) fn merge"
[`LowBattery::check`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/peripherals/mod.rs#L153 "pub(crate) fn check"
[`INTERVAL`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/gpu.rs#L12 "pub const INTERVAL: Duration = Duration::from_millis(5)"
[`Focused::paused`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/mod.rs#L384 "pub fn paused(self, uid"
[`apply`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/helper.rs#L208 "pub fn apply(control"
[`Helper::spawn`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/mod.rs#L234 "set_parent_process_death_signal"
[`Watchdog::stalled`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/helper.rs#L195 "pub fn stalled"
[`EXIT_NO_GPU`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/helper.rs#L25 "pub const EXIT_NO_GPU"
[`RESPAWNS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/mod.rs#L39 "const RESPAWNS"
[`Helper::stop`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/keepalive/mod.rs#L301 "async fn stop(mut self, grace"
