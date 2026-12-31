# Notifications

The shell is the notification server of the session. It shows new notifications as toasts, keeps the last 100 in a history, and tells the sending app when the user clicks, replies or closes one.

Describes v0.9.0. The code is in `crates/notify`, `crates/deskshell/src/toasts`, `crates/deskshell/src/notification`, `crates/deskshell/src/notify_cmd.rs`. [All pages](README.md)

## What runs where

The server has the bus name `org.freedesktop.Notifications` and follows version 1.3 of the freedesktop notification standard. Its one addition is inline replies. It handles one call at a time, in the order they arrive. [`CAPABILITIES`]

![Apps and the deskshell notify command call the service over the session bus, and the service sends signals back. Inside the shell process the service gives the history and the popups to the shell loop, which draws the toasts and the Hub list and sends commands back. The service writes a state file. The shell loop asks Hyprland to focus a window when that window becomes urgent.](img/notifications.svg)

The service has no part of the interface and never waits for it. Other parts of the shell also post notifications, for example the screenshot tool. Those go to the service as commands, not over the bus, and no app on the bus can replace or close them.

## A notification comes in

A hint of the wrong type is skipped and the rest of the call is used. A picture sent as raw pixels is used only when its size fits its data. Otherwise the picture named by a path or an icon name is used. [`hints::pixels`]

The text may hold simple markup such as bold, lists and links. Unknown tags are dropped and their text stays. [`Body::parse`]

The state file is `$XDG_STATE_HOME/deskshell-notifications.json`. It holds the history and the do not disturb switch, but no raw pixels. It is written to a second file and renamed, so a failed write leaves the old one whole. After a shell restart the entries are back, without buttons, because their apps no longer wait for an answer. [`write_atomic`]

These rules decide where it goes. The `expire_timeout` that the app sends is ignored.

|  | Case | What happens | Code |
| --- | --- | --- | --- |
| 1 | It replaces a notification that is still open | The old one gets the new content at the same place, with its old time. If its toast is already gone, no new toast appears. | [`Store::notify`] |
| 2 | It replaces an id that is closed or unknown | It counts as a new notification with a new id. | [`allocate_id`] |
| 3 | It is transient | It gets a toast but no place in the history. | [`transient`] |
| 4 | Do not disturb is on | It goes to the history without a toast. The only exceptions are the shell's own UPS alarms. | [`through_dnd`] |
| 5 | It is transient and do not disturb is on | Nothing can show it. The app gets its id, then “closed, expired”. | [`after_reply`] |
| 6 | The history has more than 100 entries, or more than 20 toasts wait | The oldest go. One that is then in neither list is closed as expired. | [`POPUP_CAP`]<br>[`HISTORY_CAP`] |

## A toast

The toasts share one surface at the top right of the focused monitor. It exists only while there is a toast, and it moves when another monitor gets the focus. At most three toasts show, the newest on top. A pill below them counts the rest and opens the Hub. [`MAX_VISIBLE`] [`toast_monitor`]

| Arrives | Counts down | Paused | Leaves |
| --- | --- | --- | --- |
| Slides and fades in for 240 ms. With toasts already there, it first waits up to 100 ms until the surface is tall enough. | 6 s, or 10 s for a critical one. New content for the same notification starts the time again. | While the pointer is on it, while it is dragged, or while its long text is open. | Slides out to the right. Then the toasts below move up. |
| Its time already runs. | Ends when the time is over. | Goes on with the time that was left. | It takes no more clicks. |

The time is counted in steps of 50 ms that draw nothing. [`should_run`] [`CRITICAL_LIFETIME`]

A toast has no keyboard, so a reply field shows only in the Hub. [`Message::Click`]

What the user can do with a toast:

| Input | Result |
| --- | --- |
| Click on the card | Runs the default action of the app. Without one, the Hub opens. The toast leaves in both cases. |
| Click on an action button | Runs that action. The toast leaves. |
| Drag to the right by more than 30% of its width | The toast leaves. A shorter drag slides back. |
| Close button | The toast leaves. The entry stays in the history. |
| Open the Hub | All toasts leave, because the Hub shows the same entries. |

## How a notification ends

A toast that leaves does not end the notification. It stays open in the history with its buttons, so the user can still answer it later in the Hub. It ends in one of these ways, and the app gets a `NotificationClosed` signal with the reason.

One that the app marks as `resident` stays open after an action or a reply.

| What happens | Reason | History entry | Code |
| --- | --- | --- | --- |
| The user runs an action or replies. The app gets that first. | 2, dismissed | Stays, without buttons | [`Store::invoke`]<br>[`Store::reply`] |
| The user removes the entry in the Hub, or clears the list | 2, dismissed | Removed | [`Store::dismiss`]<br>[`Store::clear`] |
| The app closes it | 3, closed by the app | Stays, without buttons | [`close_notification`] |
| It is in neither list any more, for example a transient one after its toast | 1, expired | None | [`Store::expire`] |

## An action brings the app to the front

An app that gets a click wants to show its window. The shell sends no activation token with the action, so Hyprland only marks the window as urgent. The shell finishes the job:

1. The action starts a grant for 2 s, for the name and the desktop entry of the app. [`FocusGrant::invoke`]
2. If a window with a matching class becomes urgent in that time, the grant is used up and the window gets the focus. Other urgent windows change nothing. [`FocusGrant::urgent`]
3. After 330 ms, when the window has stopped moving, the shell reads where it is. If its center is on no monitor yet, it looks again, three times in all. [`FocusGrant::timer`]
4. The cursor moves to the center of the window and the window gets the focus again. Without that, the window under the cursor could take the focus back.

## deskshell notify

A script can ask a question with `deskshell notify --action KEY=LABEL SUMMARY`. The command posts a normal notification over the bus, waits for the answer and prints the key that the user picked. It then closes the notification. [`notify_cmd::run`]

It waits 30 minutes unless `--wait` says otherwise. When the time is over, or on Ctrl+C, it closes the notification and prints nothing. It ends with exit code 0 also without an answer, so a script must look at the output.

It listens only to the server that took the notification. If the shell restarts, the command ends, because ids start at 1 again and could belong to something else. [`watch_owner`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| Another notification server runs already | The shell waits in the queue for the name and takes over when the other one leaves. [`request_name`] | The toasts of the other server |
| The session bus cannot be reached at start | The shell runs without a notification service until its next start. Its own messages are dropped too. | No toasts, an empty history, a warning in the journal |
| The state file is broken | It is renamed to `deskshell-notifications.json.bad`. The history starts empty and do not disturb is off. [`quarantine`] | An empty history |
| The state file cannot be written | The old file stays. The next change tries again. | A warning in the journal |
| A picture cannot be read | The notification shows without it. | The icon of the app, or none |
| The monitor with the toasts goes away | The surface opens again on another monitor. The time of each toast goes on. | The toasts on the other monitor |
| A fullscreen window has the monitor | Stock Hyprland does not draw the toasts there. Their time runs as usual. | The entries in the Hub |

[`CAPABILITIES`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/server.rs#L23 "pub const CAPABILITIES"
[`hints::pixels`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/hints.rs#L171 "fn pixels("
[`Body::parse`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/notification/markup.rs#L37 "pub fn parse(markup: &str)"
[`write_atomic`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/persist.rs#L211 "pub(crate) fn write_atomic"
[`Store::notify`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L161 "let in_history = replace(&mut state.history, &entry)"
[`allocate_id`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L102 "fn allocate_id"
[`transient`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L192 "if !transient {"
[`through_dnd`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L200 "if !state.dnd || through_dnd {"
[`after_reply`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L217 "// Transient under DnD: nothing can show it"
[`POPUP_CAP`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L17 "pub(crate) const POPUP_CAP"
[`HISTORY_CAP`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/persist.rs#L18 "pub(crate) const HISTORY_CAP"
[`MAX_VISIBLE`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/toasts/mod.rs#L35 "pub const MAX_VISIBLE"
[`toast_monitor`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell.rs#L1168 "fn toast_monitor(&mut self"
[`should_run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/toasts/mod.rs#L202 "fn should_run(&self"
[`CRITICAL_LIFETIME`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/toasts/mod.rs#L38 "pub const CRITICAL_LIFETIME"
[`Message::Click`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/toasts/mod.rs#L750 "Message::Click(key) => {"
[`Store::invoke`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L429 "fn invoke("
[`Store::reply`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L465 "fn reply("
[`Store::dismiss`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L394 "fn dismiss(&mut self"
[`Store::clear`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L414 "fn clear(&mut self"
[`close_notification`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L226 "pub fn close_notification("
[`Store::expire`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/store.rs#L350 "fn expire(&mut self"
[`FocusGrant::invoke`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/focus.rs#L100 "pub fn invoke(&mut self"
[`FocusGrant::urgent`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/focus.rs#L109 "pub fn urgent(&mut self"
[`FocusGrant::timer`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/focus.rs#L129 "pub fn timer(&mut self"
[`notify_cmd::run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/notify_cmd.rs#L177 "pub(crate) async fn run("
[`watch_owner`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/notify_cmd.rs#L324 "async fn watch_owner("
[`request_name`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/server.rs#L361 "async fn request_name("
[`quarantine`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/notify/src/persist.rs#L203 "pub(crate) async fn quarantine"
