# Hub

The Hub is one popover with the notifications, the quick controls, the connections and the load of the machine. It does no work by itself. It shows what the services report and sends them commands.

Describes v0.9.3. The code is in `crates/deskshell/src/panel/hub`, `crates/deskshell/src/shell/hub.rs`, `crates/system/src/model.rs`, `crates/system/src/helpers.rs`. [All pages](README.md)

## What runs where

![Four services and the Hyprland store run as tasks in the shell process. Each talks to its own part of the system and publishes a state. The Hub in the message loop copies these states and sends commands to the four services.](img/hub.svg)

Arrows to the right carry a new state. Arrows to the left carry commands. The Hub sends nothing to Hyprland itself, the system service does that.

## What it holds

The Hub opens in the middle under the bar, from the status icons, the bell or `deskshell ipc hub toggle`. It has three columns. On a narrow monitor the middle column gives up the space. [`Hub::view`]

| Part | Shows | More about it |
| --- | --- | --- |
| Notifications | The history, one card for each app | [Below](#the-notification-list) and [Notifications](notifications.md) |
| Clock | Time and date, buttons for the clipboard, the lock and the power menu | [Clipboard](clipboard.md), [Lock screen](lock.md) |
| Eight tiles | Wi-Fi, Bluetooth, microphone, do not disturb, awake, night light, HDR, VRR | [Network and Bluetooth](network.md), [Media and volume](media.md), [Displays](displays.md), [Idle](idle.md) |
| Three sliders | Brightness, output volume, input volume | [Displays](displays.md), [Media and volume](media.md) |
| CPU card | Three modes, and the isolation switch where the CPU has it | [Power profiles and CPU](power.md) |
| Updates | How many wait, and one button for [all updates](updates.md#the-update-button) or to check again | [Package updates](updates.md), [AUR review](aur-review.md) |
| Connections | Tabs for network, Bluetooth, audio and devices with a battery. Devices shows only while there is one. | [Network and Bluetooth](network.md), [Media and volume](media.md), [System stats](stats.md) |
| Load | CPU, memory and GPU | [System stats](stats.md) |

### Right click

A right click on the Wi-Fi, Bluetooth or microphone tile opens its tab on the right side. So does a right click on a volume slider. A right click on night light goes back to its schedule. [`tile`]

## From a click to the answer

The Hub has no function that changes the system. Each click goes this way:

|  | Step | Detail | Code |
| --- | --- | --- | --- |
| 1 | Check | The click becomes a message. The Hub looks at its copy of the state. If the control has nothing to act on, it ends here. | [`controls::update`] |
| 2 | Command | The Hub puts a command into a list. | [`Effect`] |
| 3 | Send | After the message, the shell gives each command to the queue of its service. It never waits for a service. | [`hub_effects`] |
| 4 | Answer | The service does the work and publishes its new state. |  |
| 5 | Copy | The shell copies this one state into the Hub and builds its texts again. | [`hub_changed`] |
| 6 | Draw | Only the Hub is drawn again, not the bars. | [`redraw`] |

### When the change shows

The Hub always draws the state of the service, never its own guess. Some services publish the wanted value first and do the work after that, so their controls answer at once.

| Control | The change shows | Code |
| --- | --- | --- |
| Microphone, volume | At once. The audio service changes its state and then tells PipeWire. | [`set_volume`] |
| Brightness | At once. The monitor needs longer, so while it is busy only the last value counts. | [`next_job`] |
| Night light, VRR | At once. After the work the service reads the real value and shows that. | [`flip`] |
| HDR | When Hyprland reports the new color mode of the focused monitor | [`hdr`] |
| Wi-Fi, Bluetooth | When NetworkManager or BlueZ reports it |  |
| CPU mode, isolation | When the change is done |  |
| Do not disturb, awake | At once |  |

### Sliders

A press or a drag sets the value under the pointer. The wheel moves it by 5%. A click on the icon of a volume slider mutes the device. During a drag the bar follows the pointer. Any other change slides there in 100 ms. [`FILL_DURATION`]

### CPU mode

A click on the mode that is already set does nothing. During a game the shell may have set Performance itself. Then a click on Performance keeps it after the game. [`CpuMode`]

## The notification list

The Hub groups the history by app name. The app with the newest entry is on top. A group of two or more starts as a stack that shows only the newest entry. [`group_by_app`]

| Click | On a stack | In an open group |
| --- | --- | --- |
| The card | Opens the group | Nothing. The arrow in its header closes the group. |
| The X of an entry | Removes all entries of the app | Removes this entry. The X in the header removes all. |
| An action button | Runs the action and closes the Hub | The same |
| Reply | Sends the text, the Hub stays open | The same |
| A link | Opens it, the Hub stays open | The same |

- A text is cut after three lines. An arrow to show all of it comes only when something is cut. [`COLLAPSED_LINES`]
- The age is “now”, minutes, hours, or the date after one day. It moves on once a minute.
- A group with a critical entry is red.
- Icons and pictures are read on a thread that may block. The list shows without them until they are there. [`load_missing`]
- The service removes the entries of a group one by one. The Hub hides all of them with the first one, so the group leaves in one piece. [`dismiss_group`] [`hide_dismissed`]

## Open and close

Some work is only useful while someone looks at it. So it runs only while the Hub is open. [`Hub::open`] [`Hub::close`]

| Opens | Open | Closes |
| --- | --- | --- |
| Copies all states, reads the displays, starts the scans for Wi-Fi and Bluetooth and the load | Follows every new state | Stops the scans and the load, forgets a typed password and errors |
| all toasts leave | load every 5 s, clock and ages every minute | the tab and open groups stay |

The Hub keeps copies, because the drawing holds on to its data longer than a service can lend it. While the Hub is closed nothing is copied. Each opening listens to the services anew, so a change between the copy and the start of listening is not lost. [`HubState`] [`changes`]

[Shell loop and panels](shell.md) describes what closes the Hub and what happens under a prompt or on the lock screen.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| There is no microphone or speaker | The control takes no click. | A pale tile, and a pale slider with “None” |
| No monitor can change its brightness | The slider takes no click. Each opening of the Hub looks for a monitor again. [`RefreshIfUnknown`] | A pale slider with “No DDC display” |
| hyprsunset does not run | The night light tile takes no click. | A pale tile |
| A service refuses a change | Its state stays or goes back. | The control as before. HDR and VRR also show a toast, connections a line under the list. |
| NetworkManager does not run | The Wi-Fi tile takes no click. | “NetworkManager is not running” on the network tab |
| A picture of a notification cannot be read | The entry shows without it. | A bell in place of an app icon |
| The service keeps an entry that the user removed with its group | The Hub shows it again at the next opening. [`release`] | The entry is back |

[`Hub::view`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/mod.rs#L381 "pub fn view<'a>(&'a self, env"
[`tile`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/controls.rs#L323 "Some(Message::NightLightSchedule),"
[`controls::update`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/controls.rs#L75 "pub fn update("
[`Effect`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/mod.rs#L94 "pub enum Effect {"
[`hub_effects`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/hub.rs#L187 "pub(super) fn hub_effects(&mut self)"
[`hub_changed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/hub.rs#L151 "pub(super) fn hub_changed("
[`redraw`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/hub.rs#L85 "fn redraw(id: window::Id)"
[`set_volume`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/media/src/audio/service.rs#L333 "async fn set_volume("
[`next_job`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/brightness.rs#L89 "fn next_job(&mut self)"
[`flip`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/service.rs#L937 "fn flip(&self, action: DisplayAction)"
[`hdr`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/hub.rs#L39 "fn hdr(state: Option"
[`FILL_DURATION`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/slider.rs#L13 "const FILL_DURATION"
[`CpuMode`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/controls.rs#L176 "if power.mode != Some(mode) || power.boosted"
[`group_by_app`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/notify/src/view.rs#L38 "pub fn group_by_app("
[`COLLAPSED_LINES`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/notifications.rs#L38 "const COLLAPSED_LINES"
[`load_missing`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/notifications.rs#L645 "fn load_missing<"
[`dismiss_group`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/notifications.rs#L783 "fn dismiss_group("
[`hide_dismissed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/notifications.rs#L519 "fn hide_dismissed("
[`Hub::open`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/mod.rs#L198 "// What went while the Hub was closed"
[`Hub::close`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/mod.rs#L204 "pub fn close(&mut self)"
[`HubState`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/hub.rs#L29 "pub struct HubState {"
[`changes`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/hub.rs#L75 "fn changes<T: Send"
[`RefreshIfUnknown`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/brightness.rs#L73 "Msg::RefreshIfUnknown => {"
[`release`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/hub/notifications.rs#L697 "pub fn release(&mut self)"
