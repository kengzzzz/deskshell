# Overview

The overview shows all numbered workspaces at once, one lane for each, with a live picture of every window. A window can be focused, moved to another workspace or put in another place, with the keyboard or the mouse. Hyprland does every change. The overview only asks for it and shows the result.

Describes v0.8.0. The code is in `crates/deskshell/src/panel/overview`, `crates/core/src/overview.rs`. [All pages](README.md)

## What runs where

![Hyprland sends events to the Hyprland store in the shell, which gives the overview the windows and workspaces. The overview asks Hyprland to focus, move or swap windows. The capture thread gets the pictures of the windows from Hyprland and tells the overview about new frames. The overview tells it which windows to show.](img/overview.svg)

The overview keeps no list of its own between two openings. It draws what the store knows. The page [Live thumbnails](thumbnails.md) describes the capture.

## Lanes and cards

- Each numbered workspace has a lane, in the order of the numbers, whatever monitor it is on. Below the last one comes an empty lane for a new workspace, up to number 10. [`Lanes::build`]
- The cards of a lane follow the places of the windows, from left to right, then from top to bottom. [`visual_order`]
- All lanes with windows share the height of the screen, each between 260 and 400 px. An empty lane is 64 px high. If they do not fit, the list scrolls. [`Layout::build`]
- A card has the shape of its window and is at least 240 px wide. A long lane scrolls sideways.
- Until the first picture of a window arrives, its card shows the icon of the app.

Windows on special and on named workspaces have no card.

## Opening

1. The panel shows at once what the store has in memory. The active window is selected. [`Overview::open`]
2. It asks the store to read everything from Hyprland again, because some changes, such as a new window size, come without an event.
3. It tells the capture thread which windows it shows.
4. A change in the first 400 ms can be the answer to step 2, so the cards jump to their places. After that they glide. [`OPENING`]

## Keys and mouse

| Input | What it does | Then |
| --- | --- | --- |
| Arrow keys | Left and right go along the lane. Up and down go to the lane above or below, if it has windows, and keep the position in it. | Stays open |
| Tab | Selects the next window in Hyprland's own list | Stays open |
| Enter, or a click on a card | Focuses the window and scrolls it into view | Closes |
| 1 to 9, 0 | Moves the window to that workspace, 0 is 10 | Closes |
| Alt and an arrow | Swaps the window with its neighbor | Closes |
| Drag | Moves the window, see below | Stays open |
| Wheel | Scrolls the lane under the pointer. At its end, the list of lanes scrolls. | Stays open |
| Esc, or a click beside the panel | Nothing | Closes |

The number keys go by their place on the keyboard, so they work with every layout. [`key_message`] [`select_workspace`]

## Drag a card

| In the hand | Waiting | Landing |
| --- | --- | --- |
| The card follows the pointer. The lane or card under it lights up. Near the left or right end of a lane, the lane scrolls. | The card stays where it was dropped, while Hyprland moves the window. | It glides to the place that Hyprland reports. Without a change, it glides back. |
| Starts after 10 px. Less is a click. | 250 ms at most | The panel stays open. |

| Dropped on | What Hyprland is asked to do |
| --- | --- |
| Another workspace, or a card in it | Move the window to that workspace, without going there |
| A card in the same workspace | Focus the window, then swap it left or right, once for each card on the way |
| Its own card, or outside the lanes | Nothing |

### After a move

Hyprland can move the pointer when the focus changes, so the last command puts it back where the card was dropped. Then the store reads the windows again. [`drop_move`] [`Overview::dropped`] [`ANSWER`]

Which card is under the pointer comes from where the cards are drawn at that moment, also while they glide. The place of a drop counts from where the cards will rest. [`Pointer::card_at`]

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| Hyprland does not carry out a drop | After 250 ms the card goes back. | The card glides to its old place |
| The dragged window closes | The drag ends. | The card is gone |
| A window gives no picture | The other cards are not affected. | The app icon on its card |
| The monitor has another size than Hyprland said | The panel is laid out again with the real size, once it is known. | Nothing |
| The connection to Hyprland is lost | The last known windows stay. The store connects again by itself. | Keys and drops have no effect until then |

[`Lanes::build`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/overview.rs#L75 "pub fn build(&mut self, windows: &[Window]"
[`visual_order`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/overview.rs#L37 "pub fn visual_order("
[`Layout::build`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/overview.rs#L364 "pub fn build(&mut self, lanes: &Lanes"
[`Overview::open`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/overview/mod.rs#L225 "pub fn open(&mut self, env"
[`OPENING`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/overview/mod.rs#L46 "const OPENING: Duration"
[`key_message`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/overview/mod.rs#L1232 "pub fn key_message("
[`select_workspace`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/overview.rs#L163 "pub fn select_workspace("
[`drop_move`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/overview.rs#L234 "pub fn drop_move("
[`Overview::dropped`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/overview/mod.rs#L698 "fn dropped(&mut self"
[`ANSWER`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/overview/cards.rs#L16 "pub const ANSWER"
[`Pointer::card_at`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/overview/pointer.rs#L45 "fn card_at("
