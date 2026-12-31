# Launcher

The launcher is one text field with a list under it. It finds apps, calculates, runs commands and searches the web. The search itself runs in the shell, on lists that are already in memory, so each key gives new rows at once.

Describes v0.8.0. The code is in `crates/deskshell/src/panel/launcher`, `crates/core/src/launcher`, `crates/apps`, `crates/deskshell/src/launch.rs`, `crates/core/src/binds.rs`, `crates/core/src/terminal.rs`. [All pages](README.md)

## What runs where

![The app index thread reads desktop files and icons and gives the list to the launcher. The bang list task downloads the list from duckduckgo.com. The launcher keeps start counts in a file. It sends expressions to a qalc process and gets answers. It starts an app through a deskshell launch process, or asks Hyprland to start it as a floating window.](img/launcher.svg)

The app index and the bang list are ready before the launcher opens. Only a calculation waits for another process.

## What a text means

The first letter of the text can switch the mode. The letter then becomes a mark in front of the field. Backspace in an empty field goes back one step. [`prefix_mode`] [`step_back`]

An empty text shows only the field. The rows of all modes are built by one function from the text and the lists. [`results::build`]

| Starts with | Rows, from the top | Enter |
| --- | --- | --- |
| Anything else | The answer of a calculation, matching apps, a web search | Copies the answer, starts the app, or opens the browser |
| `>` Commands | Actions of the shell and the power menu, then “Run” with the text | Does the action, or runs the text in the user's shell |
| `@` Filters | Eight filters, such as categories, keywords or window class. After a filter, the apps that match in it. | Picks the filter, then starts the app |
| `!` Bangs | Sites from DuckDuckGo's list of bangs, 50 at most. `!yt cats` puts the search on YouTube first. | Picks the site, then opens the search in the browser |

## Which app is first

Every word of the text must be in the name, the generic name, the keywords, the description or the ID of the app. If not, only the name counts, and it must match closely. The first rule that fits an app gives its place. [`app_score`]

|  | Rule | Example |
| --- | --- | --- |
| 1 | The name is the text | `files` for Files |
| 2 | The name starts with the text | `fire` for Firefox |
| 3 | A word of the name starts with it | `office` for Libre Office |
| 4 | The name contains it | `fox` for Firefox |
| 5 | A word of the generic name or the keywords starts with it | `browser` for Firefox |
| 6 | The letters are in the name in this order, or the text has a typing error | `vsc` for Visual Studio Code |
| 7 | The words are only in the description or the ID |  |

### Equal apps

Among apps with the same rule, the one that was started more often comes first, then the name decides. [`rank_apps`]

Rule 6 needs at least three letters. One typing error is allowed from four letters on, two from eight. [`score_with`]

## Calculator

A text counts as a calculation when it has a digit and also a space or a sign such as `+`, `*` or `(`. A `=` at the start forces it. [`calc_expression`]

| At once | After 60 ms | Answer |
| --- | --- | --- |
| A small calculator in the shell answers sums with `+ - * /` and brackets. | Without a new key, the text goes to `qalc`, which also knows units and currencies. | The answer of `qalc` takes the first row, if it still belongs to the text and says something new. |
| Up to 100 characters | One process at a time, 5 s at most | Enter copies it. |

Without `qalc` on the system, only the small calculator works. [`calc::run`] [`calculate`]

## Starting an app

1. The launcher adds one to the count of the app and closes. [`launch_app`]
2. It starts `deskshell launch` with the program of the desktop entry. An app that needs a terminal gets one.
3. `deskshell launch` checks that the program exists and may run. [`find_program`]
4. It asks systemd for a scope of its own and waits for it, 10 s at most. [`join_scope`]
5. It replaces itself with the app.

So each app has its own scope and does not belong to the shell. It keeps running when the shell restarts.

Shift and Enter starts the app as a floating window in the middle of the screen. Then Hyprland runs the same command with a rule for the new window. For a text in the Commands mode, Shift and Enter runs it in a terminal that stays open. [`float_dispatch`]

## The lists stay fresh

| List | Comes from | Read again | Code |
| --- | --- | --- | --- |
| Apps | The `applications` folders of the user and the system. The user's entry wins, and a hidden entry hides the system's one. | 100 ms after the last change in a folder, or after 1 s if changes go on | [`Index::from_parsed`]<br>[`rescan`] |
| Icons | The icon theme | With the apps, and when the theme changes. The pictures load one by one on a blocking thread, visible rows first. | [`icon_stream`] |
| Bangs | A file in the user's cache folder | Downloaded when it is over 7 days old | [`bangs::run`] |
| Counts | `deskshell-launcher.json` in the user's state folder | Only at start. Each change writes a second file and renames it. | [`usage::save`] |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The program is missing or may not run | No scope is made. The process ends. | A toast with the reason |
| systemd does not make the scope in 10 s | The app does not start. | A toast with the reason |
| `qalc` fails or takes over 5 s | It is stopped. A simple sum still has its answer from the small calculator. | No answer row for units |
| The bang list cannot be downloaded | The old list stays. The download is tried again after 30 minutes. | Without any list, “Bang list unavailable”. A search with `!` still opens DuckDuckGo. |
| The counts file is broken | The counts start at 0, and the next start of an app writes a new file. | Apps with the same rule are in a different order |
| An icon is missing | The general icon for a program is used. | A plain icon |

[`prefix_mode`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/query.rs#L269 "fn prefix_mode("
[`step_back`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/query.rs#L231 "pub fn step_back("
[`results::build`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/results.rs#L48 "pub fn build<'a, L, U>("
[`app_score`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/rank.rs#L150 "pub fn app_score("
[`rank_apps`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/rank.rs#L204 "pub fn rank_apps<T: Rankable>("
[`score_with`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/fuzzy.rs#L98 "fn score_with("
[`calc_expression`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/query.rs#L315 "pub fn calc_expression("
[`calc::run`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/launcher/calc.rs#L29 "pub async fn run("
[`calculate`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/math.rs#L7 "pub fn calculate("
[`launch_app`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/launcher/mod.rs#L834 "pub fn launch_app("
[`find_program`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/launch.rs#L140 "fn find_program("
[`join_scope`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/launch.rs#L206 "async fn join_scope("
[`float_dispatch`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/core/src/launcher/quote.rs#L39 "pub fn float_dispatch<S"
[`Index::from_parsed`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/apps/src/index.rs#L33 "pub fn from_parsed("
[`rescan`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/apps/src/service.rs#L290 "fn rescan("
[`icon_stream`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/launcher/mod.rs#L718 "fn icon_stream("
[`bangs::run`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/launcher/bangs.rs#L114 "async fn run("
[`usage::save`]: https://github.com/kengzzzz/deskshell/blob/v0.8.0/crates/deskshell/src/panel/launcher/usage.rs#L122 "pub fn save(path"
