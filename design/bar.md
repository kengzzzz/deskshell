# Bar

Every monitor has one bar at the top. It shows the workspaces, the windows of the workspace on that monitor, the tray, the state of the system and the clock. All bars share one state, and each bar draws only when something on it changes.

Describes v0.9.3. The code is in `crates/deskshell/src/bar`, `crates/deskshell/src/shell/bars.rs`, `crates/deskshell/src/clock.rs`, `crates/core/src/bar.rs`. [All pages](README.md)

## What runs where

![Hyprland sends events to the Hyprland store in the shell, which passes a new state to the shell loop. Services for audio, network, media, tray and notifications pass their state to the shell loop too. The shell loop tells the bars to redraw, and the bars send clicks back. The loop turns clicks into commands to Hyprland or to a service.](img/bar.svg)

The bar never asks for a state while it draws. Services push changes to the shell loop, and the loop compares them with what the bars show.

## The parts

A bar is a layer surface on the top layer. It takes no keyboard and reserves its height at the top of the monitor, so tiled windows stay below it. It opens when Hyprland reports a monitor and closes when the monitor goes. [Shell loop and panels](shell.md) describes the loop itself. [`bar_settings`]

| Part | Shows | Mouse |
| --- | --- | --- |
| Launcher button | The user's picture, or a plain icon | Left opens the [launcher](launcher.md), right the list of key binds |
| Workspace dots | The numbered workspaces of all monitors. The focused one is wide, one that wants attention is red. | Click goes to it, the wheel goes to the next or previous one and wraps around |
| Tray | Icons of running apps | See [Tray](tray.md) |
| Tabs, in the middle | The windows of this monitor's workspace | Click focuses, the wheel moves the focus one column |
| Update pill | The running system update or AUR build, how much is done, or that it waits for a password | Click opens the [panel of the updates](updates.md#the-panel) at the run |
| Media pill | Cover art and eight level bars while a player has a track | Left opens [Media](media.md), right is play or pause |
| Recording pill | The time of the running [screen recording](recording.md) | Click stops it |
| Microphone and camera dots | That an app uses one of them now | Hover shows which apps |
| Status icons | Network, Bluetooth, volume, microphone, and a cup while the screen is kept awake | Click opens the [Hub](hub.md), the wheel changes the volume by 5%, a click on the microphone mutes it |
| Bell | How many [notifications](notifications.md) the history holds, and if do not disturb is on | Left opens the Hub, right switches do not disturb, middle clears the history |
| Clock | Time and date | Click opens the [calendar](calendar.md) |

A panel opens on the monitor of the bar that was clicked. A second click closes it. All clicks go through one function that has no side effects. It only answers with a request, and the shell loop runs it. [`Bars::update`] [`bar_request`]

The name of the app behind a microphone or camera dot comes from its window. If the process has no window, its parents are searched, then its systemd unit, then its process name. [`bar_in_use`]

## Window tabs

The tabs follow the layout on the screen. [`Tabs::build`]

1. Tiled windows come first, from left to right, then from top to bottom.
2. After a thin line comes the focused floating window, if there is one.
3. The other floating windows share one chip that shows how many there are. Each click on it brings the next one to the front. Pinned windows are not counted. [`cycle_stack`]

Only the focused window shows its name. That is the name from its desktop entry, or else the window title without the app name at the end. The others show their icon. The space for the name is between 60 and 320 px and shrinks with the number of windows. [`title_max_width`]

In a scrolling layout some windows are outside the screen. A window counts as on screen when more than 100 px of it are visible, or more than a quarter of a narrow one. If any tiled window is off screen, a frame marks the tabs that are on it, and the others are pale. [`is_on_screen`]

Each bar remembers the last focused window of its monitor, so its tab keeps the name while another monitor has the focus. A click on a tiled window focuses it and scrolls it into view. A click on a floating one focuses and raises it. [`focus_window`]

## When it draws

Every change goes through a comparison first. A volume step that keeps the same icon, for example, draws nothing.

| Change | Which bars draw | Code |
| --- | --- | --- |
| A window moves, opens, closes or gets focus | Only the bars of monitors whose tabs change | [`monitor_changed`] |
| A workspace dot or the keyboard layout changes | All | [`Hypr::sync`] |
| Network, audio, bell, tray, media or update | All, if a value on the bar is different | [`sync_audio`] |
| The music plays | All, up to 60 times a second, if a level bar moved by a pixel | [`sync_spectrum`] |
| The clock | All, once a minute | [`set_time`] |
| A recording runs | All, once a second | [`seconds`] |
| The pointer enters a chip | Only that bar | [`redraws`] |

An animation asks for the next frame only while something still moves. A bar under a fullscreen window gets no frames from Hyprland. Its values jump to their end, and what leaves the bar is dropped by a timer after 170 ms instead of by a frame. When the fullscreen window goes, the bar is already correct and nothing plays late. [`bar_exit_timer`] [`next_exit`] While every bar is covered, the shell loop does not take the levels of the music at all. [`spectrum_frames`]

## Level display and tooltip

| In the tabs | Over fullscreen | Tooltip |
| --- | --- | --- |
| A change of volume, microphone or brightness shows its level in place of the tabs, on the focused monitor. | If a fullscreen window covers the bar, the level shows in a small window above everything. | Opens under a tab, or under the microphone and camera dots, and follows it when it moves. |
| Hides 1.8 s after the last change. | Short text messages also show here, and only here. | After 400 ms of hover. A click or the level display closes it. |

Each new level gets a new number. The timer that hides the display carries the number it was started for, so an old timer never hides a newer level. [`Osd::hide`] [`place`] [`bar_tip_due`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The connection to Hyprland breaks | The store tries again after 100 ms, then waits longer each time up to 5 s, and reads everything again. | The last dots and tabs until then |
| The audio service has no speaker or microphone | The wheel does nothing. A click on the microphone icon opens the Hub. | A crossed out speaker, a gray microphone |
| An app has no icon in the theme | The general icon for a program is used. | A plain icon |
| Cover art does not load in 10 s, or is larger than 8 MiB | It is skipped. The next track tries again. | A music note |
| There is no user picture | The launcher button uses an icon. | A plain person icon |
| A window closes under the pointer | No leave event comes, so the shell itself ends the hover and closes the tooltip. | Nothing |
| A monitor is unplugged | Its bar, tooltip and tray menu close. | The bars of the other monitors stay |

[`bar_settings`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/bars.rs#L2037 "pub fn bar_settings("
[`Bars::update`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/mod.rs#L347 "pub fn update(&self, monitor: Option<&str>"
[`bar_request`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/bars.rs#L1469 "fn bar_request("
[`bar_in_use`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/bars.rs#L955 "fn bar_in_use("
[`Tabs::build`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/core/src/bar.rs#L65 "pub fn build("
[`cycle_stack`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/core/src/bar.rs#L155 "pub fn cycle_stack("
[`title_max_width`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/core/src/bar.rs#L186 "pub fn title_max_width("
[`is_on_screen`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/core/src/bar.rs#L40 "pub fn is_on_screen("
[`focus_window`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/core/src/bar.rs#L248 "pub fn focus_window("
[`monitor_changed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/hypr.rs#L167 "pub fn monitor_changed("
[`Hypr::sync`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/hypr.rs#L109 "pub fn sync(&mut self"
[`sync_audio`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/status.rs#L68 "pub fn sync_audio("
[`sync_spectrum`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/media.rs#L91 "pub fn sync_spectrum("
[`set_time`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/mod.rs#L292 "pub fn set_time("
[`seconds`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/recording.rs#L79 "pub fn seconds("
[`redraws`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/mod.rs#L98 "pub fn redraws("
[`bar_exit_timer`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/bars.rs#L453 "fn bar_exit_timer("
[`spectrum_frames`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/bars.rs#L235 "fn spectrum_frames("
[`next_exit`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/anim.rs#L709 "pub fn next_exit("
[`Osd::hide`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/osd.rs#L59 "pub fn hide("
[`place`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/bar/osd.rs#L76 "pub fn place("
[`bar_tip_due`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/bars.rs#L1638 "fn bar_tip_due("
