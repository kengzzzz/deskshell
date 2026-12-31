# Network and Bluetooth

The shell shows and changes the state of NetworkManager and BlueZ. It keeps no network settings of its own. Both services save theirs and go on without the shell.

Describes v0.8.0. The code is in `crates/net`, `crates/deskshell/src/panel/hub/connections.rs`. [All pages](README.md)

## What runs where

![NetworkManager and BlueZ send their state over the system bus to one task each in the shell process. The Bluetooth task also writes the block switch of the adapter in the kernel. Both tasks publish one shared state, which the shell loop shows in the bar and the Hub, and take commands from it.](img/network.svg)

The two tasks are independent, so one works while the other service is gone. The rest of the Hub has its [own page](hub.md).

## How the shell knows the state

Each task reads everything once at its start and then follows the signals of its service. It never asks again on a timer.

- A task knows the bus address of the program that owns the service's name, and ignores signals from any other sender. [`on_signal`]
- Calls go to that address too, not to the name. So a call never starts a service, and it never reaches a new instance by mistake. [`set_property`]
- When the service restarts, the task drops its state and reads all of it again. [`set_owner`]

### From access points to networks

NetworkManager lists access points and saved profiles. The Hub shows one row for each network name:

| Shown | Comes from | Code |
| --- | --- | --- |
| Signal strength and security | The access point in use, or else the strongest one with this name | [`derive`] |
| Known | At least one saved profile with this name fits the Wi-Fi device | [`Derived.known`] |
| The profile that a click uses | The active one, or else the one that was used last | [`reference_profile`] |
| Order in the list | Connected first, then known networks, then by signal | [`sorted_networks`] |

### Scanning

The Hub asks for a scan when it opens and then every 10 s until it closes. It leaves out a scan when NetworkManager has one that is younger than that, also when another program asked for it. [`Scanner::timeout`] While the Hub is closed there is no scan, and only connected and known networks are kept in the list.

## Joining a Wi-Fi network

A click on a network that is not connected does one of three things:

| Network | A click | Code |
| --- | --- | --- |
| Known, or open | Connects at once | [`select_network`] |
| New, with a password (WPA, WPA2, WPA3) | Opens the password field in the row | [`asks_password`] |
| New, any other security | Shows a hint to use `nmtui`. The button for it is below the list | [`UNSUPPORTED_TEXT`] |

### What the task sends

1. It looks up the network again in its own current state. A network that is gone or already connected ends here. [`connect`]
2. For a known network, it activates the saved profile. With a new password, the password is put into the saved profile first, and the rest of the profile stays. [`Plan::Update`]
3. For a new network, NetworkManager makes a profile for the access point and saves it. [`Plan::Add`]

The answer to such a call only says that the connection starts. If it fails later, NetworkManager reports it with two signals, one for the connection and one with the reason, in any order. The task waits for both and shows one error. [`active_state`] A missing or wrong password opens the password field again. [`sync_error`]

### Clicks on a list that moves

A connected network and a connected Bluetooth device have a Disconnect button. A saved one has an X to forget it. The two stand in the same place, so a second click could hit the wrong one. After such a row changed, all rows ignore clicks for 0.5 s. [`SETTLE`] The shell also refuses to forget a network that is in use. [`forget`]

A click on a connected network or cable copies its IP address.

## Bluetooth

The Hub uses the first adapter that BlueZ lists and shows its devices.

### On and off

BlueZ turns every adapter on at boot. So off does two things in this order. It tells BlueZ to power off, then it sets the adapter's soft block in the kernel. systemd restores that block at the next boot, so Bluetooth stays off.

On removes the block, and BlueZ then powers the adapter by itself. Without a block, the task tells BlueZ to power on. An adapter with a hardware block gives an error.

Power commands run one after the other. A command waits 5 s at most for the one before it. An off that was overtaken in this way does not set its block any more. [`set_powered`]

### Devices

| Device | A click | Code |
| --- | --- | --- |
| Not paired | Pairs. The shell cannot answer a request for a PIN, for such a device there is a button that opens Blueman | [`bluetooth_action`] |
| Paired | Connects | [`device_call`] |
| Connecting | Nothing. The Cancel button stops it, and this shows no error | [`on_done`] |
| Connected | Nothing. Only the button disconnects | [`DisconnectDevice`] |

### Searching

The shell searches for devices while the Hub is open. It stops only a search that it started, and it stops that one also when the shell ends. When Bluetooth goes on while the Hub is open, the search starts then. [`follow_adapter`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| NetworkManager does not run or stops | Its state is cleared. The task waits until the name is back on the bus. | “NetworkManager is not running”, Bluetooth still works |
| BlueZ does not run or stops | The same for Bluetooth. | “No Bluetooth adapter available”, the network still works |
| NetworkManager or BlueZ refuses a call | The service's own message is kept until the next command. | The message under the list |
| A connection fails after it started | The reason of the device is shown. [`error_text`] | “Connection failed” with the reason, or the password field |
| The kernel refuses the Bluetooth block | The adapter is off, the log has a warning. | Bluetooth is on again after the next boot |
| The system bus is not there at the shell's start, or does not answer in 5 s | No network service until the shell starts again. | “NetworkManager is not running” |

[`on_signal`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/mod.rs#L174 "header.sender().map(|s| s.as_str()) != self.owner"
[`set_property`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/bus.rs#L124 "pub(crate) async fn set_property("
[`set_owner`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/mod.rs#L108 "async fn set_owner("
[`derive`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/model.rs#L413 "let reference_ap = aps"
[`Derived.known`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/model.rs#L436 "known: !profiles.is_empty()"
[`reference_profile`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/model.rs#L407 "let reference_profile = active_profile"
[`sorted_networks`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/view.rs#L128 "pub fn sorted_networks("
[`Scanner::timeout`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/scan.rs#L36 "pub(crate) fn timeout("
[`select_network`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/view.rs#L161 "pub fn select_network("
[`asks_password`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/hub/connections.rs#L597 "fn asks_password("
[`UNSUPPORTED_TEXT`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/view.rs#L10 "pub const UNSUPPORTED_TEXT"
[`connect`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/mod.rs#L401 "fn connect(&mut self, interface"
[`Plan::Update`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/mod.rs#L703 "Self::Update { profile, psk } => {"
[`Plan::Add`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/mod.rs#L683 "Self::Add { ap, psk } => {"
[`active_state`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/mod.rs#L299 "fn active_state("
[`sync_error`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/hub/connections.rs#L391 "fn sync_error("
[`SETTLE`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/hub/connections.rs#L48 "const SETTLE"
[`forget`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/nm/mod.rs#L486 "fn forget(&mut self, interface"
[`set_powered`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/bluez/mod.rs#L258 "fn set_powered("
[`bluetooth_action`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/view.rs#L268 "pub fn bluetooth_action("
[`device_call`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/bluez/mod.rs#L407 "fn device_call("
[`on_done`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/bluez/mod.rs#L522 "if error.is_some() && device.state == BtState::Disconnecting"
[`DisconnectDevice`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/hub/connections.rs#L503 "Message::DisconnectDevice(path) => {"
[`follow_adapter`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/bluez/mod.rs#L106 "fn follow_adapter("
[`error_text`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/net/src/view.rs#L193 "pub fn error_text("
