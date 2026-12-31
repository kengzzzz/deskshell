# Clipboard

The shell watches the clipboard and keeps a private history of what was copied, until logout. When deskshell itself copies something, a small separate process holds it, so a shell restart does not empty the clipboard.

Describes v0.9.0. The code is in `crates/wl/src/clipboard`, `crates/core/src/clipboard`, `crates/deskshell/src/panel/clipboard`, `crates/deskshell/src/clipboard_cmd.rs`. [All pages](README.md)

## What runs where

![Apps copy to Hyprland. The watcher thread in the shell reads each new copy and passes it to the shell loop, which stores it in files. The panel asks the shell loop to copy, remove or clear. For each copy the shell starts one clipboard serve process, which holds the selection in Hyprland so apps can paste it.](img/clipboard.svg)

The top row shows how a copy gets into the history. The bottom row shows how deskshell copies something. The two meet in Hyprland, so the watcher also sees deskshell's own copies come back. That moves an entry to the top when it is copied again.

## A copy comes in

Each new copy passes these checks in this order. A dropped copy only leaves a debug log line. The clipboard itself keeps working, only the history misses that copy. The middle-click selection is never recorded.

|  | Check | If it matches | Code |
| --- | --- | --- | --- |
| 1 | More than 64 types, or 16 KiB of type names | Dropped, nothing read | [`OfferTypes::push`] |
| 2 | Marked as a password (`x-kde-passwordManagerHint`) | Dropped, nothing read | [`screen`] |
| 3 | Made by deskshell before the last Clear | The clipboard is emptied again | [`stale_marker`] |
| 4 | No file list, text or image in it | Dropped, nothing read | [`pick`] |
| 5 | Comes from Bitwarden's browser extension, which sets no password mark | Dropped, only its source address was read | [`skipped_source`] |
| 6 | One type takes over 2 s, or all together pass 16 MiB | Dropped | [`LIMITS`]<br>[`State::pump`] |
| 7 | A newer copy arrives while this one is read | Dropped, the newer one is read | [`State::selection`] |
| 8 | Over 64 MiB of copies already wait to be stored | Dropped | [`Budget::try_reserve`] |
| 9 | Its read started before the last Clear | Dropped | [`admit`]<br>[`Store::add`] |
| 10 | Only blank text or an empty image | Dropped | [`keep`] |
| 11 | Same main content as an entry in the history | The old entry moves to the top, the new copy is not stored | [`place`] |
| 12 | Nothing above matched | New entry on top | [`Store::add_selection`] |

## The history

An entry keeps up to three types, which are the file list, the best text and the best image. The main content is the image if there is one, then the file list, then the text. It decides how the row looks and what counts as the same copy.

The history holds at most 100 entries of 16 MiB each and 256 MiB in all. Past that, the oldest entries go. [`MAX_ENTRIES`]

It lives in `$XDG_RUNTIME_DIR/deskshell/clipboard`, one file per type and an `index.json`. Only the user can read the folder and its files, and the store never follows a link there. [`open_private`]

The index is written to a second file and renamed, so a failed write leaves the old one whole. Files of a deleted entry go only after that rename. [`write_index`]

Copied text never appears in the logs. They show types and sizes.

## deskshell copies something

This path serves the history panel, the launcher's calculator, the color picker and screenshots. The Copy button in satty uses it too, through `deskshell clipboard copy --png`. Each copy starts one `deskshell clipboard serve` process, which goes through three states.

| Starting | Holding | Finishing |
| --- | --- | --- |
| Gets the types and bytes on stdin, sets the selection, then answers “ok”. | Answers every paste, up to 64 at once. A paste that takes no bytes for 5 s is cut. | Another app has the clipboard. Pastes that already run may finish. |
| Without an “ok” in 2 s it is killed, and a toast says that the copy failed. | Ends when another app copies, or on Clear. | Exits when they are done, after 2 s at most. |

The shell's side is [`copy_until`], the process runs [`serve`]. The unit has `KillMode=process`, so the process outlives a shell restart or crash.

## Remove and Clear

**Remove** deletes one entry. If the clipboard holds that entry at that moment, it is emptied too. Otherwise the entry would still paste, and the watcher would record it again after a shell restart. If something else was copied since, the clipboard is left alone. [`Store::delete_selection`] [`Watcher::clear_selection`]

**Clear** adds one to a clear count, called `epoch` in the code. Three things follow:

1. The watcher drops the copy it is reading and empties the clipboard and the middle-click selection. [`Command::Clear`]
2. The store deletes every entry. [`Store::clear`]
3. Copies that deskshell has started are ended. [`moved_past`]

Every copy carries the count from when it started. Checks 3 and 9 refuse a copy with an older count, so work that finishes late does not bring old content back. The count starts at 0 with each shell start.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The copy process does not start, or gives no “ok” in 2 s | It is killed. The clipboard keeps its old content, or ends up empty if the process had just taken it over. | A toast |
| Hyprland offers no clipboard protocol | Nothing is recorded until the next shell start. The history still shows, but copying from it fails. | A toast on each copy |
| The watcher loses its connection to Hyprland | It reconnects after 100 ms, then waits longer each time up to 5 s, and reads the current clipboard again. | Nothing |
| Remove or Clear while the watcher is not connected | Only the history changes. The clipboard keeps its content, and the watcher records it again when it is back. | The entry returns |
| The history folder is a link or belongs to another user | The history stays in memory and is gone after a shell restart. | A warning in the journal |
| One entry cannot be written, for example when the folder is full | That entry stays in memory and is gone after a restart. | A warning in the journal |
| The index file is broken | It is renamed to `index.json.corrupt`. The history starts empty and the old content files are deleted. | An empty history |
| Something is copied while the shell is down | Only the latest copy is recorded, once the shell is back. | Nothing |

[`OfferTypes::push`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/proto.rs#L140 "pub fn push(&self, mime: String)"
[`screen`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/watch.rs#L141 "fn screen(types"
[`stale_marker`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell/clipboard_link.rs#L60 "pub fn stale_marker"
[`pick`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/core/src/clipboard/history.rs#L66 "pub fn pick<S"
[`skipped_source`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard.rs#L27 "pub fn skipped_source"
[`LIMITS`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell/clipboard_link.rs#L26 "pub const LIMITS"
[`State::pump`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/watch.rs#L514 "fn pump(&mut self)"
[`State::selection`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/watch.rs#L411 "fn selection(&mut self, offer: Offer)"
[`Budget::try_reserve`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/budget.rs#L22 "pub fn try_reserve"
[`admit`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell/clipboard_link.rs#L54 "pub fn admit("
[`Store::add`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panel/clipboard/store.rs#L556 "pub fn add(&mut self, epoch"
[`keep`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/core/src/clipboard/history.rs#L105 "pub fn keep<M"
[`place`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/core/src/clipboard/history.rs#L213 "pub fn place<T>("
[`Store::add_selection`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panel/clipboard/store.rs#L650 "pub fn add_selection("
[`MAX_ENTRIES`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/core/src/clipboard/history.rs#L12 "pub const MAX_ENTRIES"
[`open_private`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panel/clipboard/store.rs#L182 "pub(crate) fn open_private"
[`write_index`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panel/clipboard/store.rs#L437 "fn write_index(&mut self)"
[`copy_until`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell/clipboard_link.rs#L341 "pub(super) async fn copy_until"
[`serve`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/serve.rs#L91 "pub fn serve(offers"
[`Store::delete_selection`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panel/clipboard/store.rs#L736 "pub fn delete_selection("
[`Watcher::clear_selection`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/watch.rs#L254 "pub fn clear_selection("
[`Command::Clear`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/wl/src/clipboard/watch.rs#L677 "self.state.drop_current(\"cleared\")"
[`Store::clear`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/panel/clipboard/store.rs#L744 "pub fn clear(&mut self, epoch"
[`moved_past`]: https://github.com/kengzzzz/deskshell/blob/v0.9.0/crates/deskshell/src/shell/clipboard_link.rs#L311 "async fn moved_past"
