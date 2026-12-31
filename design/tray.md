# Tray

Apps put an icon in the bar over D-Bus, with the StatusNotifierItem protocol. deskshell keeps the list of these icons, reads what each one shows, and draws an app's menu itself. An app that does not answer never holds up the others.

Describes v0.9.0. The code is in `crates/tray`, `crates/deskshell/src/bar/tray.rs`, `crates/deskshell/src/bar/menu.rs`. [All pages](README.md)

## What runs where

![An app registers with the watcher in the shell. The watcher tells the host about the new item. The host calls the app and gets its signals. The host passes the icons and the open menu to the shell loop, which sends commands back. The shell loop draws the icons in every bar and the menu in its own surface, and has icon files loaded on a blocking thread.](img/tray.svg)

The watcher keeps the list of all icons on the session bus. The host reads the icons of that list. They are two tasks because another program may own the watcher name, and then the host uses that watcher.

## An icon comes in

|  | Step | If it does not work | Code |
| --- | --- | --- | --- |
| 1 | The app registers at `org.kde.StatusNotifierWatcher` with a bus name or an object path. A path belongs to the app that sent it. | An address that is already on the list is skipped | [`qualify`] |
| 2 | The watcher asks the bus if the name has an owner. It never starts a program for this. | The registration is dropped | [`has_owner`] |
| 3 | The watcher sends a signal, and the host adds the address to its own list. | A bad address is dropped | [`add_address`] |
| 4 | The host reads all properties of the item with one call. | The icon does not show | [`loaded`] |
| 5 | The icon joins the others. Its category and its name decide the place, once. |  | [`insert_sorted`] |

### Calls do not wait

The host sends a call and goes on. The answer comes back in the same queue as the signals, so both are handled in the order of the bus. An answer that takes over 10 s counts as failed. An answer or a signal is used only if it comes from the program that owns the item. [`Calls`]

An icon goes when its program leaves the bus, or when the watcher says so. [`owner_changed`]

## What it shows

An item gives an icon name, or pictures in several sizes. A name is looked up in the app's own icon folder first, then in the icon theme. Of the pictures, the smallest one that covers 20 px is used. [`resolve`] [`closest`]

| Active | Needs attention | Passive |
| --- | --- | --- |
| The normal icon, with a second picture over it if the app sends one. | The attention icon. Without one, the normal icon stays. | The normal icon. It stays in the bar. |
| Full strength | Full strength | 55% strength |

Pictures come from other programs, so their size is checked before use. A side may be 1 to 1024 px, and the data must be long enough for it. Icon files are read and decoded on a blocking thread, not on the UI thread. [`convert_one`]

A property of the wrong type loses only that property. The rest of the item still works. [`Typed`]

## Clicks

| Input | What the app gets |
| --- | --- |
| Left click | `Activate`. If the item says that it is only a menu, the menu opens instead. |
| Middle click | `SecondaryActivate` |
| Right click | deskshell opens the app's menu. If the app offers none on D-Bus, it gets `ContextMenu` and may show its own. |
| Wheel | `Scroll` with the angle of the wheel |

A click on any icon while a menu is open closes that menu first. [`click_action`]

## The menu

| Asked | Open | Closed |
| --- | --- | --- |
| The host calls `AboutToShow`, then reads the whole menu. Nothing shows yet. | The menu shows under its icon and takes the keyboard. Changes from the app show at once. | An entry ran, Esc, a click outside, or the icon went away. The app is told. |
| The menu is read even if `AboutToShow` fails. | At most 4096 entries, 480 px wide and 640 px high. A longer menu scrolls. | Late answers for this menu are dropped. |

Only one menu is open at a time. An open panel closes when a menu opens. While a password prompt holds the keyboard, no menu opens. [`open_menu`] [`bar_open_menu`]

A submenu opens in the same surface, with a row at the top that leads back. The entry that was clicked is sent to the app before the menu closes, because some apps build a new menu on close. [`MenuView::update`] [`click_entry`]

When the app changes its menu while it is open, only the changed part is read again. Entries keep their state, and an open submenu stays open if it still exists. [`merge`]

The menu follows its icon when icons beside it come or go.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| An app does not answer when its icon is read, or answers with an error | The item stays on the list but is not shown. It is read again only after the app was restarted. | No icon for that app |
| An app does not send its menu | Each of the two calls may take 10 s. After that the menu is given up. | Nothing opens |
| Another program already owns the watcher name | The host uses that watcher. When it leaves, deskshell takes the name. | Nothing |
| The watcher name loses its owner | All icons are dropped and read again from the next owner. | The icons go and come back |
| The tray does not start in 5 s | The bar runs without it until the next shell start. | No tray icons |
| An icon name is not found, or its file is broken | The space stays empty. | An empty place that can be clicked |

[`qualify`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/watcher.rs#L91 "pub(crate) fn qualify("
[`has_owner`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/watcher.rs#L258 "async fn has_owner("
[`add_address`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/host.rs#L732 "async fn add_address("
[`loaded`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/host.rs#L807 "fn loaded(&mut self"
[`insert_sorted`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/view.rs#L47 "pub(crate) fn insert_sorted("
[`Calls`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/bus.rs#L126 "pub(crate) struct Calls<T>"
[`owner_changed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/host.rs#L660 "async fn owner_changed("
[`resolve`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/bar/tray.rs#L228 "pub fn resolve("
[`closest`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/pixmap.rs#L41 "pub fn closest("
[`convert_one`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/pixmap.rs#L19 "pub(crate) fn convert_one("
[`Typed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/wire.rs#L13 "pub(crate) struct Typed<T>"
[`click_action`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/view.rs#L38 "pub fn click_action("
[`open_menu`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/host.rs#L1093 "async fn open_menu("
[`bar_open_menu`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell/bars.rs#L1096 "fn bar_open_menu("
[`MenuView::update`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/bar/menu.rs#L127 "pub fn update(&mut self, message: Message)"
[`click_entry`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/host.rs#L1415 "async fn click_entry("
[`merge`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/tray/src/menu.rs#L214 "pub(crate) fn merge("
