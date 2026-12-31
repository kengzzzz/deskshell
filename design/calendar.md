# Calendar

A click on the clock opens a month with the Thai public holidays. The left side shows days, months or years. The right side shows the selected day and the next holidays. The holidays come from a public Google calendar and are kept in a file, so they also show without a network.

Describes v0.8.0. The code is in `crates/deskshell/src/panel/calendar` and `crates/core/src/calendar.rs`. [All pages](README.md)

## What runs where

![The holiday task fetches the feed from Google and keeps it in a cache file. It, a minute timer and the clock of the bar send messages to the message loop, which holds the calendar.](img/calendar.svg)

The clock opens the calendar on its own monitor. The command `deskshell ipc calendar toggle` opens it on the focused one.

### Opening

The calendar is a popover under the right end of the bar. A click outside or <kbd>Esc</kbd> closes it. [Shell loop and panels](shell.md) describes how popovers open and close. Each opening starts at the days page of the current month with today selected. [`Calendar::open`]

## Days, months, years

The left side has three pages. The arrow buttons and the wheel go forward and back on each page. Wheel down goes forward. A click on the title goes one page up. [`Calendar::navigate`]

| Page | Shows | One step | A click on a cell |
| --- | --- | --- | --- |
| Days | 6 weeks from Sunday to Saturday. Days of other months are dim. | 1 month | Selects the day. A dim day also turns to its month. |
| Months | 12 months and the first 4 of the next year | 1 year | Opens the days of the month |
| Years | 10 years and the first 6 of the next decade | 10 years | Opens the months of the year |

### What stays

Turning pages never changes the selected day. The today button goes back to the days page of this month and selects today.

### The slide

When the month changes, the new weeks slide in from the right for a later month and from the left for an earlier one. The slide takes 220 ms at the default motion speed. The title and the weekday names stay still. [`days`]

- The new month takes clicks at its final place from the first frame. The old month is only a picture. [`Slide`]
- A second change during the slide goes on from what is on the screen. Months that never came into view are skipped. [`State::turn`]
- With motion off the month changes at once.

## The selected day

The right side shows the weekday, the date and the year in the Buddhist era, which is the year plus 543. For another day than today it adds the distance, such as Tomorrow, Yesterday, “22d” or “13d ago”. Below that are the holidays of the day and the list of the next ones. [`relative_text`]

|  | Public holiday | Observance |
| --- | --- | --- |
| Number in the grid | Red and bold | Normal |
| Dot under the number | Red | Gray |
| Order on the same day | First | After the public holidays |

### Upcoming

The list starts at today, not at the selected day. It has 5 rows. It gives up one row for each holiday of the selected day, 2 at most, so both fit. A click on a row selects its day and turns to its month. [`Holidays::upcoming`]

### Midnight

While the calendar is open, a timer looks at the date at each full minute. On a new day, today, the distances and the upcoming list move. The selected day and the month shown stay. [`dates`]

## Holiday feed

The holiday task starts with the shell. It loads the cache file first, then fetches the feed, then waits. [`run`]

| Fetch | After a good fetch | After a failed fetch |
| --- | --- | --- |
| One GET to the public feed | Save, show, wait | Keep the old holidays, wait |
| 30 s and 8 MiB at most | 12 hours | 5 minutes |

A good fetch has a body with `BEGIN:VCALENDAR`. This keeps the login page of a public Wi-Fi out of the file. The file is written beside the old one and then renamed. The loop gets the holidays only if they differ from the ones it has, so the same feed redraws nothing. [`fetch_into`] [`publish`]

### From an event to a holiday

The parser reads only the four fields it needs. [`Holidays::parse`]

|  | Step | Detail | Code |
| --- | --- | --- | --- |
| 1 | Join folded lines | A line that starts with a space or a tab belongs to the line before. | [`unfold`] |
| 2 | Check the event | It needs a start date and a name. Without one of them the event is skipped. |  |
| 3 | Make one entry for each day | The end date is not part of the holiday. Without an end date the holiday has one day. It has 366 days at most. | [`MAX_EVENT_DAYS`] |
| 4 | Decide the kind | A description that starts with “Observance” makes an observance. Everything else is a public holiday. |  |
| 5 | Sort | By day, then public holidays first. |  |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| No network | The cache file is used. The next try is in 5 minutes. | The saved holidays |
| No network and no cache file | The months work without holidays. [`empty_text`] | “Holiday calendar unavailable” |
| The server answers with an error, is too slow, or sends something else | The fetch counts as failed and the cache file stays as it was. [`refresh`] | The saved holidays |
| One event in the feed is broken | It is skipped. The other events stay. | One holiday is missing |
| The feed ends before today | The list is empty. | “No upcoming holidays” |
| The computer sleeps over midnight with the calendar open | The timer goes on after the wake. | The new day within a minute |

[`Calendar::open`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/mod.rs#L97 "pub fn open(&mut self)"
[`Calendar::navigate`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/calendar.rs#L162 "pub fn navigate(&mut self"
[`days`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/view.rs#L118 "let weeks = slide("
[`Slide`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/slide.rs#L17 "Only the drawing moves. The new page takes input at its place"
[`State::turn`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/ui/src/slide.rs#L126 "fn turn(&mut self, key: K"
[`relative_text`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/calendar.rs#L262 "pub fn relative_text(days"
[`Holidays::upcoming`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/calendar.rs#L362 "pub fn upcoming(&self, today: Date"
[`dates`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/mod.rs#L326 "fn dates() -> impl Stream"
[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/feed.rs#L134 "async fn run(paths: Paths"
[`fetch_into`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/feed.rs#L66 "pub fn fetch_into(paths"
[`publish`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/feed.rs#L166 "fn publish(sender"
[`Holidays::parse`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/calendar.rs#L289 "pub fn parse(text: &str) -> Self"
[`unfold`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/calendar.rs#L412 "fn unfold(text: &str)"
[`MAX_EVENT_DAYS`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/calendar.rs#L12 "pub const MAX_EVENT_DAYS"
[`empty_text`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/mod.rs#L211 "pub fn empty_text(&self)"
[`refresh`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/calendar/feed.rs#L76 "pub fn refresh(paths"
