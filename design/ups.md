# UPS

The shell can watch a UPS on a serial port. It tells the user about a power outage, and it can power the computer off when the battery is low.

Describes v0.9.0. Code: `crates/system/src/ups`. [All pages](README.md)

## What runs where

![The shell loop reads the configuration file at the start. A task in the shell process asks a thread for each poll. The thread owns the serial port and talks to the UPS. The task sends states and toasts to the shell loop, and asks logind to power off.](img/ups.svg)

The Hub shows the UPS in its device list, see the [Hub page](hub.md). The task and the thread exist only when the file does.

## The poll

The UPS is set up in `$XDG_CONFIG_HOME/deskshell/ups.toml`. The key `port` names the serial port, and `power_off = true` lets the shell power the computer off. [`parse_ups`] Without this file the shell opens no serial port. It never guesses one, because bytes can do harm to an unknown device.

The shell knows only two requests of the Megatec protocol, and both only read. [`Query`]

| Request | Answer | When |
| --- | --- | --- |
| `Q1`, the status | On battery or not, battery low or not, faults, voltages, temperature | Every 5 s on mains, every 2 s on battery, and when the Hub opens [`ups_battery_interval`] |
| `F`, the rating | The rated voltages. The shell needs the one of the battery | After the port opens, and after a failed poll |

### When a status counts

A wrong status can power off the computer. So the shell takes one only when all of this is true:

1. No old bytes wait on the port before the request. [`exchange`]
2. The answer ends within 1 s. [`REPLY_TIMEOUT`]
3. The answer has exactly 8 fields, and the last one has exactly 8 status bits. [`parse_status`]
4. Nothing else comes with it.

In all other cases the poll failed. The next poll then asks for the rating first. The UPS answers in order, so the rating proves that no late status is still on its way. [`Poller::poll`]

### The charge

The status has no percent, only a voltage. On battery the shell makes a rough percent from the voltage of one cell. [`charge`] On mains it shows none, because the charger raises the voltage.

## An outage

| On mains | On battery | Battery low |
| --- | --- | --- |
| A poll every 5 s. | A poll every 2 s. | Three good reads in a row lead to the power off, when it is allowed. |
| The UPS goes to battery: a toast with the rough charge. | The battery runs low: a second toast. Mains is back: a toast, then the first state again. | Mains is back: a toast, then the first state again. |

Each toast comes once per outage. [`Policy::observe`] The toasts about the outage and the low battery show also with do not disturb on, and they have a [sound](sounds.md). When one read leads to two toasts, only the last one has it.

## Powering off

1. The file has `power_off = true`. Without it, the toast asks the user to save the work and shut down.
2. Three reads in a row say both on battery and battery low. A failed poll starts the count again. [`LOW_READS`]
3. The shell asks logind to power off. The request allows no password question, because maybe nobody is there to answer it. [`power_off_on`]
4. Only one request runs at a time, for up to 10 s. [`ups_power_off_timeout`]
5. When logind refuses or does not answer, the next low read tries again. [`power_off_failed`]

A read that says mains is back drops a request that did not go out yet. When both are ready at the same moment, the read goes first. [`run`] A request that logind already has cannot be taken back.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The file has a mistake or an unknown key | The UPS stays off, and the journal names the mistake. [`ups_backend`] | No row for the UPS in the Hub |
| The port does not exist | Each poll tries to open it again. | “No port” in the Hub |
| The user may not open the port | The same. | “No access to the port” |
| The UPS does not answer, or the answer is broken | Two failed polls keep the last status, and the third one shows the fault. Before the first status, it shows at once. [`KEEP_FAILED`] | “No reply” |
| logind refuses the power off | The next low read asks again. | One toast per outage, with the reason |
| The shell does not run | Nothing watches the UPS. | Nothing |

[`parse_ups`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/services.rs#L105 "pub fn parse_ups"
[`Query`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/megatec.rs#L6 "pub enum Query"
[`ups_battery_interval`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/service.rs#L71 "ups_battery_interval: Duration::from_secs(2)"
[`exchange`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/serial.rs#L95 "Stray::Refuse => drain(fd, deadline)?"
[`REPLY_TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/serial.rs#L18 "pub(crate) const REPLY_TIMEOUT"
[`parse_status`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/megatec.rs#L64 "pub fn parse_status"
[`Poller::poll`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/mod.rs#L155 "fn poll(&mut self) -> Reply"
[`charge`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/megatec.rs#L143 "pub fn charge(battery_volts"
[`Policy::observe`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/policy.rs#L77 "pub(crate) fn observe"
[`LOW_READS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/policy.rs#L6 "pub(crate) const LOW_READS"
[`power_off_on`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/mod.rs#L109 ".power_off(false)"
[`ups_power_off_timeout`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/service.rs#L72 "ups_power_off_timeout: Duration::from_secs(10)"
[`power_off_failed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/policy.rs#L110 "pub(crate) fn power_off_failed"
[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/mod.rs#L317 "biased;"
[`ups_backend`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/services.rs#L115 "fn ups_backend()"
[`KEEP_FAILED`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/system/src/ups/mod.rs#L273 "const KEEP_FAILED: u8"
