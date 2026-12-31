# Package updates

deskshell looks for new versions of the installed Arch packages and shows them in the Hub. The Install button runs `pacman` without a terminal and shows its progress in the bar. AUR updates are not part of it. You read each change first, in the [AUR review](aur-review.md). The check needs no root rights and changes nothing in pacman. The install runs in its own systemd unit, so it goes on when the shell restarts.

Describes v0.9.1. The code is in `crates/pacman`, `crates/system/src/install`, `crates/system/src/updates.rs`, `crates/deskshell/src/updates`, `crates/deskshell/src/update_cmd.rs`. [All pages](README.md)

## What runs where

![In the shell process, a check thread reads the package databases from the mirrors, the AUR and the local pacman folder, and gives a list to the shell. The shell sends start, PIN and cancel to an install task. That task asks systemd to start the unit system-update.service and talks to the runner in it over a socket. The runner starts a script with sudo and pacman on a pty and reads its output. sudo runs update-askpass, which asks the runner for the PIN. The runner writes a log and the last state to files.](img/updates.svg)

The runner decides everything about a run. The shell only shows the state that it gets and sends the PIN or a cancel. More than one shell can follow the same run.

## The check

A check runs at the start of the shell, then every 30 minutes, when the user asks for one, and at the start and the end of an install. While one runs, a second request waits and runs after it. [`UpdateCheck`]

A database may be at most 64 MiB to download and 512 MiB when it is unpacked. A redirect to an address of this machine or of the local network is refused, unless the configured mirror is there. [`Limits`] [`allowed`]

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | Read `pacman.conf` and the folder of installed packages. | The repositories, the mirrors and the ignored packages are the ones that pacman uses. | [`read_local`] |
| 2 | Get the database of each repository, five at a time. A mirror that has nothing newer sends nothing. | The copies are in the cache of the user, so pacman's own databases stay as they are. | [`fetch`] |
| 3 | If a mirror fails, try the next one. If all mirrors of one repository fail, the whole check fails. | A list without one repository would hide updates. | [`sync_repo`] |
| 4 | Compare each installed version with the first repository that has the package. | pacman takes the first one too. The compare rules are those of pacman. | [`check`] |
| 5 | Ask the AUR for the packages that no repository has, 100 names at a time. | If only the AUR fails, the official part still counts. The AUR part of the last check is kept for packages that did not change. | [`update_packages`] |

## The install

Install covers the packages of the repositories and Flatpak. It never builds a package. When approved AUR packages need a build tool from the repositories, it installs that too.

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | The install job asks systemd to start the unit `system-update.service`. The PIN sheet shows at once. | The name can be used only once, so two installs never run together. | [`launch`] |
| 2 | The runner opens a socket in a folder that only the user can open. It starts nothing yet. | A cancel at this point costs no failed login. | [`run`] |
| 3 | The job connects and checks that the other side is the main process of the unit. | The PIN must go to the runner and nowhere else. | [`connect`] |
| 4 | The first PIN comes. The runner keeps it in memory and starts the script on a pty. | sudo remembers a login for one terminal. All later steps run on the same pty. | [`start_child`] |
| 5 | `sudo` runs `update-askpass`, which gets the PIN over the socket and prints it for sudo. | The runner answers only a process below the script, and `update-askpass` asks only a process above itself. | [`accept`]<br>[`ask`] |
| 6 | The login works and the script prints a marker line. Then it runs `pacman -Syu` without questions, installs the build tools, drops the login, and runs `flatpak update` if Flatpak is installed. | From this line on, nothing in the shell can stop the run. | [`CHILD_SCRIPT`] |
| 7 | The script ends. The runner writes the last state to a file, sends it and exits. | If no shell is connected, it waits 10 s for one. A later shell reads the file and shows the end. | [`finish`] |

## PIN and cancel

The runner counts the questions of sudo. A PIN names its run and its question, so a PIN that comes late never answers another question. A cancel names its run too. [`pin`] [`cancel`]

| First question | PIN sent | Asked again | Install runs |
| --- | --- | --- | --- |
| sudo does not run yet. The runner waits 300 s for a PIN. | sudo checks it. With a security key, it may wait for a touch. | The PIN was wrong and sudo asks once more. The 300 s start again. | sudo took the PIN. The held PIN is cleared. |
| Cancel ends the run at once. | Cancel is refused, because the install may start at any moment. | Cancel refuses the question, and sudo gives up. | Cancel is refused until the end. |

A PIN that the user types before the runner is ready waits for the first question. A cancel in that time waits too, for up to 5 s. `deskshell ipc updates cancel` follows the same rules and prints why a cancel was refused. [`can_stop`] [`settle_held`]

## Progress and end

The runner reads the output of pacman line by line and turns it into a step, a package name and a count. The language of the script is fixed to English for this. New states go to the shell at most every 250 ms, and at once when the step changes. All finished lines also go to `~/.cache/desktop/system-update.log`. [`handle`] [`publish`]

| End | Toast | Buttons |
| --- | --- | --- |
| Done | How many packages changed and how long it took | View log |
| Done, and the kernel, a driver or another basic package changed | The names, and “Reboot to finish” | Reboot, View log |
| Done, and AUR updates wait | Also how many wait for a review | Review, View log. After a kernel update it is Reboot, View log. |
| Done, but Flatpak failed | Also “Flatpak apps were not updated” | As above |
| sudo did not take the PIN | “Update not authorized” | View log |
| pacman failed | “Update needs your input”, with the last error line | Open in terminal, View log |
| Cancelled | None |  |

## Updates from the AUR

An AUR package is a build script that anyone can upload, so a person reads the change first. The Hub has a “Review” button beside Install for this, and the toast at the end of an install says how many wait. If approved packages wait, the end of an install starts their build. The build and the install of the built packages are two more runs of the same unit. The build has no PIN and can be cancelled until its end. The install asks for a second PIN. All of it is on the page [AUR review](aur-review.md). [`Kind`]

## The terminal

An install without questions cannot decide everything. When pacman needs an answer, the toast opens a terminal with `deskshell update-terminal`. It has nothing to do with the AUR. [`update_terminal`]

|  | Step | Why |
| --- | --- | --- |
| 1 | Show how many updates wait, and ask once. | A terminal that opened by mistake changes nothing. |
| 2 | `pacman -Syu` with its normal questions. This step is left out when no official update waits. | sudo asks for the PIN and does not remember the login. [`PACMAN`] |
| 3 | `flatpak update`, if Flatpak is installed. | It needs no answers. |

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| A check fails | The last list stays. The next try is after 5 minutes. Before the first good check it is after 3 s, and each new wait is two times as long, up to 5 minutes. | The reason above the list. In the first 20 s after the start it still says that it checks. |
| The unit cannot start | Nothing runs. | “Couldn't start the update” |
| No PIN within 300 s | The run ends as a cancel. | The sheet closes |
| The runner does not answer a cancel within 5 s | The shell does not stop the unit, because the install may run. | “Couldn't cancel the update” |
| pacman fails half way, for example because a new file is there already | The script ends there. Steps that are finished stay finished. A new check starts. | The error, and the button for the terminal |
| sudo asks again after the login worked | The question is refused and the run fails. | “sudo asked for the PIN again” in the toast |
| The runner crashes | The shell sees the closed socket and the ended unit. It looks for the last state in the file, then counts the run as failed. | “The update stopped unexpectedly” in the toast |
| The shell restarts | The run goes on. The new shell finds the socket and gets the state at once. | The progress again |
| The user session ends | systemd stops the unit. The runner tells the script to end and writes the run down as cancelled. | Nothing |

[`UpdateCheck`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/service.rs#L761 "struct UpdateCheck {"
[`Limits`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/pacman/src/lib.rs#L52 "pub struct Limits {"
[`allowed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/pacman/src/fetch.rs#L200 "fn allowed(origin"
[`read_local`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/pacman/src/db.rs#L84 "pub fn read_local("
[`fetch`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/pacman/src/fetch.rs#L338 "pub fn fetch("
[`sync_repo`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/pacman/src/lib.rs#L307 "fn sync_repo("
[`check`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/pacman/src/lib.rs#L146 "pub fn check(config"
[`update_packages`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/services.rs#L533 "pub fn update_packages("
[`launch`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/service.rs#L901 "async fn launch("
[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/runner.rs#L359 "pub async fn run(config"
[`connect`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/service.rs#L379 "async fn connect(&self, path"
[`start_child`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/runner.rs#L1207 "fn start_child("
[`accept`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/runner.rs#L786 "fn accept(&mut self, stream"
[`ask`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/askpass.rs#L43 "pub async fn ask("
[`CHILD_SCRIPT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/runner.rs#L51 "pub const CHILD_SCRIPT"
[`finish`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/runner.rs#L1365 "async fn finish("
[`pin`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/gate.rs#L99 "pub fn pin(&mut self, run_id"
[`cancel`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/gate.rs#L130 "pub fn cancel(&mut self, run_id"
[`can_stop`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/gate.rs#L83 "pub fn can_stop(&self)"
[`settle_held`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/service.rs#L603 "async fn settle_held("
[`handle`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/parse.rs#L309 "pub fn handle(&mut self, text"
[`publish`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/runner.rs#L1329 "fn publish(&mut self, force"
[`Kind`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/system/src/install/launch.rs#L6 "pub enum Kind"
[`update_terminal`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/update_terminal.rs#L17 "pub fn main(args"
[`PACMAN`]: https://github.com/kengzzzz/deskshell/blob/v0.9.1/crates/deskshell/src/update_terminal.rs#L15 "const PACMAN"
