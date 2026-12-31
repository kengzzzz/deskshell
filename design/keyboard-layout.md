# Keyboard layout

For people who type in more than one keyboard layout. deskshell remembers the layout of each window and of each panel with a text field, and sets it when that window or panel gets the keyboard. A PIN prompt always gets the first layout.

Describes v0.9.0. The code is in `crates/deskshell/src/keyboard_layout`, `crates/deskshell/src/shell/keyboard_link.rs`. [All pages](README.md)

## What runs where

![The layout module is a task in the deskshell process. Hyprland sends it events, answers its questions about the keyboards and switches them. The shell tells it which surface has the keyboard. It looks in /dev/input for new keyboards, keeps the saved layouts in the file layouts.json, and waits while the marker file of the lock exists.](img/keyboard-layout.svg)

Hyprland has no layout per window, and its layout key changes only the keyboard that it is pressed on. The module adds the rest from outside. With one layout in the Hyprland config it does nothing.

## Who gets which layout

The shell knows which of its own surfaces has the keyboard, because Wayland tells it. If none has it, a window has it. [`keyboard_holder`] The first layout is the first one in `kb_layout` of the Hyprland config.

| Who has the keyboard | Layout at the start | When the user switches |
| --- | --- | --- |
| A window | Its own, or the first one for a new window | Saved for this window until it closes |
| Launcher, clipboard, key binds, Hub | Its own, or the first one | Saved for this panel |
| A PIN prompt | Always the first one | Undone |
| A password field, in the keyring prompt or for Wi-Fi in the Hub | The first one | Works, but is not saved. The next prompt starts with the first layout again. |
| Other panels and menus, such as the overview | Stays as it is | Works, but is not saved |
| No window, or the lock | Stays as it is | Not touched |

One function holds these rules. It only decides, and the module then does what it says. [`Memory::step`]

## From an event to a switch

The module does not follow the layout from event to event. Each event only makes it look, and it decides from what Hyprland says at that moment. [`look`]

1. It is woken by a new focus, a layout switch, a config reload, a reconnect, another panel, a lock or an unlock. Events that already wait are taken together. [`note`]
2. It asks Hyprland in one request whether the session is locked, which window is active, and which layout each keyboard has. [`COMMANDS`]
3. If the session is locked, it stops here until the unlock.
4. If something new came in during the request, the answer can be old. It asks again.
5. If the keyboard went to another window or panel, it looks up that layout and sets it. Nothing is saved.
6. If the same window or panel still has the keyboard, but a keyboard has another layout than the module set, the user switched it. The new layout is saved, and all other keyboards get it too.

So the module does not need to tell its own switches from the user's. After its own switch, the next look finds no difference.

## Was it the user?

A layout can change without the user. In these cases the module sets the right layout again and saves nothing.

| Reason | How it is seen |
| --- | --- |
| A keyboard is plugged in or comes back over Bluetooth. It starts in the first layout. | Hyprland has not named it before, or it is in the first layout and the kernel made an input device with its name in the last 3 s. [`just_plugged`] |
| A device that is a keyboard only by name, such as a power button or a YubiKey | By name. It is still switched with the others, because Hyprland can give a window the layout of the device that was used last. [`QUIET`] |
| The Hyprland config is reloaded | The event. The module waits 200 ms, because Hyprland builds the keyboards again first. [`RELOAD_SETTLE`] |
| An unlock, or a new connection to Hyprland | The event |

A virtual keyboard and a keyboard with another list of layouts are left alone. If the list in the config changes, all saved layouts are dropped, because their numbers mean other layouts then.

## With the lock

The lock runs without the shell, so it switches layouts itself. If the active layout is not English, it sets the first layout, and after the unlock the second one. Both can look like the user's switch.

- The lock makes the file `deskshell-lock.layout` before its first switch and removes it after its last one. The module waits for that, but not longer than 2 s, and then sets the layout of the window. [`lock_is_busy`]
- Each switch by the module ends with the question if the session is locked. If the lock came in between, the keyboards go back to the first layout. [`switch`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| Hyprland does not answer | The module asks again after 250 ms. The wait doubles up to 5 s. A new event makes it ask at once. [`RETRY`] | The old layout stays for that time |
| Hyprland does not switch one keyboard | That keyboard is left alone until the next reload or reconnect. Otherwise it would look like a switch by the user each time. | That keyboard keeps its layout. The others work. |
| The shell restarts | The layouts are read from `layouts.json`. Windows that closed meanwhile are dropped. [`load`] | Nothing |
| `layouts.json` is broken, or is from another Hyprland session | It is ignored. The active window keeps the layout that is set, all others start with the first one. | The layouts must be set once more |
| The marker file of the lock stays | The module goes on after 2 s. | After an unlock the layout can be wrong for 2 s |
| The user switches in the few milliseconds of a focus change | The switch can be lost. | The switch must be done again |

`DESKSHELL_KEYBOARD_LAYOUT=0` in the environment of the shell turns the module off. [`enabled`]

[`keyboard_holder`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell/keyboard_link.rs#L69 "fn keyboard_holder("
[`Memory::step`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/memory.rs#L180 "pub fn step(&mut self, look"
[`look`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L295 "async fn look("
[`note`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L248 "fn note(&mut self, notice: Notice)"
[`COMMANDS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L501 "const COMMANDS: [&str; 4]"
[`just_plugged`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/plug.rs#L45 "pub fn just_plugged()"
[`QUIET`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/memory.rs#L17 "const QUIET: [&str; 6]"
[`RELOAD_SETTLE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L26 "const RELOAD_SETTLE"
[`lock_is_busy`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L405 "fn lock_is_busy("
[`switch`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L421 "async fn switch(&mut self"
[`RETRY`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L33 "const RETRY: [Duration; 2]"
[`load`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/store.rs#L24 "pub fn load(path"
[`enabled`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/keyboard_layout/mod.rs#L35 "pub fn enabled("
