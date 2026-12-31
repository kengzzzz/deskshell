# Displays

The Hub changes the brightness, the night light, VRR and HDR. The shell does not draw or color the screen itself. It asks the monitor, hyprsunset and Hyprland to do it.

Describes v0.9.1. The code is in `crates/system/src/brightness.rs`, `crates/system/src/ddc`, `crates/system/src/display.rs`, `crates/hypr/src/sunset.rs`. [All pages](README.md)

## What runs where

![The shell loop sends commands to a display task and a brightness task in the same process. The display task talks to hyprsunset and Hyprland over their sockets and writes state files that Hyprland's config reads. The brightness task runs one I2C job at a time on a blocking thread, which talks to the monitor.](img/displays.svg)

The two tasks do not wait for each other. A slow monitor does not hold up night light, VRR or HDR. The tiles and the slider are on the [Hub page](hub.md).

## What each control does

The Hub has four display controls. Each works on the running session, and two are saved in a file:

| Control | What it changes | Saved | Code |
| --- | --- | --- | --- |
| Brightness | The backlight of one monitor | Not by the shell | [`VCP_LUMINANCE`] |
| Night light | The color temperature, through hyprsunset | Not by the shell, hyprsunset has its own schedule | [`Sunset::toggle`] |
| VRR | Hyprland's `misc:vrr`, which is off, or on for fullscreen windows | `vrr-mode` | [`toggle_vrr`] |
| HDR | The color mode of the focused monitor | `<monitor>.hdr` | [`toggle_hdr`] |

### One action at a time

Night light, VRR and HDR share one queue. The next action starts only when the one before it is done, because each one reads the current state first and then changes it. [`DisplayPart::run`] The night light and VRR tiles change at once, before the action ran. After each action everything is read again, so a wrong tile corrects itself. [`flip`]

## Brightness

The shell talks to the monitor over DDC/CI, a small protocol on the I2C wires of the video cable. A read can hold up the graphics driver and make the screen skip a frame. So the shell reads as rarely as it can.

### Finding the monitor

1. The first search starts 5 s after the shell, or at once when the Hub opens. [`ddc_delay`]
2. With one connected monitor, the bus that was found the last time is tried first. It counts only when the monitor's ID data (EDID) on that bus is the same as the one the kernel reports. [`on_bus`]
3. Otherwise the shell takes the buses that the kernel links to a connector, and for the other connectors it compares the EDID on each display bus. [`detect`]
4. The first of them that answers a brightness read is used, in the order of the bus numbers. Its number is saved for the next start.

Only buses of a graphics card, a dock or a DisplayPort hub are opened. [`is_display_bus`] Other I2C buses can have memory modules and mainboard chips on them, and the shell must not touch those.

### Setting the value

The slider shows the new value at once. One I2C job runs at a time, and while it runs only the newest value waits, so a fast move of the slider sends a few values and not all of them. [`next_job`] A write is tried 4 times and a read 10 times. [`Timing`] After the first read the shell knows the value from its own writes and does not ask the monitor again.

## Night light, VRR and HDR

### Night light

hyprsunset holds the tint and can have profiles for times of the day. The shell asks it for the temperature, the gamma, whether the tint is off, and the profile that is due now. [`reading`] Then a click does this:

| Now | A click sends | Code |
| --- | --- | --- |
| Off, and the profile that is due has a tint | `reset`, which goes back to the profile | [`Reading::toggle`] |
| Off, and there is no such profile | The last temperature if it is under 6000 K, or else 4500 K | [`turn_on`] |
| On, and the profile that is due has no tint | `reset` | [`turn_off`] |
| On, in all other cases | Tint off and full gamma | The same |

### Back to the schedule

A right click on the tile sends `reset` in any state.

### VRR and HDR

Hyprland forgets both when its config is read again. So the shell writes the choice into a file, and the user's Hyprland config must read these files. A file is written beside the old one and then renamed, so it is never half full. [`write_state`]

VRR is set in Hyprland first and saved after that. HDR works the other way round:

1. The shell looks up the focused monitor and its color mode in Hyprland. It refuses when the monitor cannot do HDR.
2. It writes `on` or `off` into the file of this monitor and tells Hyprland to reload its config.
3. It asks Hyprland every 50 ms for up to 2 s whether the monitor switched. [`hdr_switched`]
4. When it did not switch, the old value goes back into the file, and Hyprland reloads again. [`restore_hdr_state`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| No monitor answers, or `/dev/i2c-N` may not be opened | The search runs again each time the Hub opens. | “No DDC display” on a slider that is off |
| A brightness write fails 4 times | The log has a warning. The value is not read back. | The slider shows the new value, the monitor has the old one |
| hyprsunset does not run or takes over 1 s | The tile is off and goes back to its old state. [`TIMEOUT`] | No night light |
| Hyprland refuses the VRR change | Nothing is saved. | A toast with the reason |
| The state file cannot be written | VRR changes, but only until the config is read again. HDR does not change. | A toast that says so |
| The Hyprland config does not read the HDR file | After 2 s the file gets its old value. | A toast that says “HDR did not switch” |

[`VCP_LUMINANCE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/ddc/mod.rs#L15 "pub const VCP_LUMINANCE"
[`Sunset::toggle`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/hypr/src/sunset.rs#L268 "pub async fn toggle("
[`toggle_vrr`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/display.rs#L248 "pub(crate) async fn toggle_vrr("
[`toggle_hdr`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/display.rs#L309 "pub(crate) async fn toggle_hdr("
[`DisplayPart::run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/service.rs#L969 "actions.push(action, |action| control.action(action))"
[`flip`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/service.rs#L937 "fn flip(&self, action: DisplayAction)"
[`ddc_delay`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/service.rs#L65 "ddc_delay: Duration::from_secs(5)"
[`on_bus`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/ddc/detect.rs#L134 "fn on_bus("
[`detect`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/ddc/detect.rs#L174 "pub fn detect("
[`is_display_bus`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/ddc/detect.rs#L77 "fn is_display_bus("
[`next_job`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/brightness.rs#L89 "fn next_job(&mut self)"
[`Timing`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/ddc/mod.rs#L50 "impl Default for Timing"
[`reading`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/hypr/src/sunset.rs#L234 "async fn reading("
[`Reading::toggle`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/hypr/src/sunset.rs#L103 "fn toggle(&self) -> &'static [Toggle]"
[`turn_on`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/hypr/src/sunset.rs#L107 "fn turn_on(&self)"
[`turn_off`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/hypr/src/sunset.rs#L117 "fn turn_off(&self)"
[`write_state`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/display.rs#L162 "pub fn write_state("
[`hdr_switched`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/display.rs#L227 "async fn hdr_switched("
[`restore_hdr_state`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/display.rs#L299 "async fn restore_hdr_state("
[`TIMEOUT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/hypr/src/sunset.rs#L14 "pub const TIMEOUT"
