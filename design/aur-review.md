# AUR review

An AUR package is a build script that anyone can upload. So deskshell first shows what changed in it, and builds only the files that you approved. The build runs in a closed systemd unit without sudo and without your files. Your PIN comes at the end, when the built packages are checked. No AUR helper takes part. deskshell fetches the files, `makepkg` builds and `pacman` installs.

Describes v0.9.3. The code is in `crates/pacman/src/review`, `crates/system/src/install`, `crates/deskshell/src/aur`, `crates/deskshell/src/panel/aur_review`, `crates/deskshell/src/shell/aur_link.rs`. [All pages](README.md)

## The flow

![In the shell, the files come from the AUR as one archive, the review panel shows the difference and an approval is stored on disk. Then come three runs of system-update.service, one after the other. The first installs official packages and build tools after the first PIN. The second builds the approved files in a closed unit and checks the packages. The third installs them after the second PIN.](img/aur-review.svg)

sudo is not logged in while code from the AUR runs. The first run drops its login before it ends, and the build run never has one.

|  | Step | Why | Code |
| --- | --- | --- | --- |
| 1 | You review and approve. This can be days before the update. | Reading needs no root rights, so it needs no PIN. | [`act`] |
| 2 | The button at the bottom left starts the first run. It updates the official packages and Flatpak, and installs the missing build tools. Without an official update and without a missing tool, this run and its PIN are left out. | AUR packages are built against the newest libraries. A tool stays installed, so it costs a PIN only once. | [`CHILD_SCRIPT`] |
| 3 | When that run ended well, the build run starts by itself. It builds the approved packages one after the other. | A package that was built against older libraries may not start after the update. | [`after`]<br>[`run`] |
| 4 | If the review panel shows the build, it asks for the second PIN by itself. If it shows a package, only its button changes to Install. If the panel is closed or has no keyboard, or the session is locked, a toast with an Install button says that the packages are ready. The button of an older toast installs nothing else. It only opens the panel. | The PIN field never covers what you read, and never takes the keyboard from another program. | [`Watch`]<br>[`built`] |
| 5 | After the second PIN, `pacman -U` installs them. | The PIN is for the packages that are named above the field, and for nothing else. | [`AUR_INSTALL_SCRIPT`] |

The three runs use the same unit, so two of them never run together. The next one starts only when systemd reports the old one as gone. The shell reads the next step from the end of the last run and from the disk, so a restart of the shell does not lose it. How a run, its PIN and its cancel work is on the [page about package updates](updates.md). [`Kind`]

## The files

The AUR offers all files of a package as one archive. deskshell reads this archive and does not use git. The build later uses the same files, so a file that is missing in the review is missing in the build too.

| Part | Rule | Code |
| --- | --- | --- |
| Download | One at a time, from `aur.archlinux.org`, at most 1 MiB. It starts when the panel opens and stays in memory. | [`load`] |
| Content | One folder with normal files. A link, a special file, a path that leads out of the folder or a repeated name ends the review. | [`unpack`] |
| Digest | One SHA-256 over the names, the executable bits and the bytes of all files. | [`digest`] |
| Approval | The digest, the version, the package names that it covers and a copy of the files, in `~/.local/state/deskshell/aur`. | [`approve`] |

An approval covers only packages that are installed already and that no official repository has. So a build script that says it makes `sudo` gives nothing. If the files on the AUR change after an approval, the new change needs its own approval. The old one stays valid for its own files.

## The panel

It is the [panel of all updates](updates.md#the-panel). It opens with Update in the Hub or with `deskshell ipc review toggle`. On the left are the packages below System, on the right is what changed since your last approval. A package that was never approved is shown in full. The build tools that it needs stand above the diff.

### The run

The run is in the same panel. At the bottom left is the button that starts it, and then a row with its progress. A click on that row shows the run on the right, in place of the diff. A click on a package shows its diff again, and the run goes on. A panel that opens during a run shows the run. [`run_view`]

| The right side shows | What is in it |
| --- | --- |
| The steps | What one press leads through, such as “Update system”, “Build 3”, “Install 3”. A key stands at each step that asks for a PIN. What you approve or take back during the update changes the steps after it. [`Way`] |
| The PIN and the touch | What the run installs, and the field for the PIN. Every key goes to the field, and the list is locked. |
| The progress | The step and how much is done, with Log and Stop. While packages are built, the list on the left says which one is built now. |

**Closing the panel never stops a run.** It goes on, the bar shows it, and a toast tells the end. Only Stop ends a build. At the PIN field Esc and Cancel end the run, because it has not changed anything yet. The panel shows the package again then, and closes only if there is no package in it. Nothing else can close it while it asks. [`auth_takes_escape`] If the prompt ends while you still type, for example after 300 s, `A`, `S` and `Enter` do nothing until you pause for one second. If its monitor goes away, a small sheet opens with an empty field. [`auth_host_closed`]

After an install the panel closes if no package is left in it.

### Labels

Labels say where to look. None says that a package is safe, and none approves by itself. [`labels`]

| Label | When |
| --- | --- |
| Version and checksums only | Every changed line sets the version, the release number or a checksum to a plain value. One other line, or anything more on such a line, removes the label. |
| Install script changed | An install script or a pacman hook is new or different. These run as root. |
| New download address | A source points to another server or project than before. |
| Checksum turned off | A source that had a checksum now has none. |
| New maintainer | The AUR names another maintainer than at your last approval. |
| 5 hours old | The last change is younger than 3 days, so few people have seen it. |
| Never reviewed | There is no approval to compare with. |
| Large change, 12,431 lines | More than 1,000 lines changed. |

### Nothing is hidden

| What could hide | What the panel does | Code |
| --- | --- | --- |
| A letter that looks like another one | Everything outside plain ASCII is marked. Invisible characters and those that turn the direction of the text are drawn as codes, such as `U+202E`. | [`parts`] |
| A small change beside a large one | The PKGBUILD comes first, then install scripts, then the other files from the smallest change to the largest. A list above names each file with its number of changed lines. | [`changes`] |
| A change that has no text | A changed executable bit, a changed line end and an empty new file each have a row. | [`Note`] |
| The end of a long line | Long lines wrap. Nothing is cut. | [`wrap`] |

### Approve

Approve works after the diff was on the screen for one second and the end of each file was visible. A held key counts once. A press that began on another package is dropped. So a quick second press cannot approve a package that you have not seen. [`READING`] [`may_act`]

| Key | Does |
| --- | --- |
| `Up` `Down` | Chooses a package or System |
| `Page Up` `Page Down` `Space` | Scrolls the diff, or the list of System |
| `A` | Approves, or takes an approval back that is not installed yet |
| `S` | Skips the package until the panel opens again |
| `Enter` | Presses the button at the bottom left, or shows the run. It needs no approval. What is not approved waits. |
| `Esc` | Closes the panel. A run goes on. |

## Where a package stands

The state of a package comes from the files on disk and the last update check. It is worked out again after each check and each run. [`stand`]

| To review | Approved | Build failed | Ready |
| --- | --- | --- | --- |
| The AUR has an update, and its files are not approved. | The approved files are not installed yet. | The build of exactly these files failed. | The package is built and checked. |
| You approve or skip. | The next build takes them. | Only “Build again” starts it again. If official updates wait or are not known, the system update comes first. | It waits for the second PIN. |

A package that is built from the newest commit of a project, such as a `-git` package, often has a higher version than the AUR shows. For these the date of the AUR files counts and not the version. New commits of the project alone do not start a build. [`from_vcs`]

If you install an older version by hand, the package comes back as approved, because you have read these files already. Take back sends it to the review again. A `-git` package does not come back before its files change on the AUR, because its version does not tell which one is older. [`went_back`]

## The closed build

For each package the build run copies the approved files to a new folder and checks their digest. Then it asks systemd for a transient unit that runs `makepkg` once, from the download to the finished package. [`build`] [`closed_properties`]

| The build wants to | Result | Set by |
| --- | --- | --- |
| Become root, with sudo or another way | Not possible. The kernel keeps this for every child process too. | `NoNewPrivileges`, `PrivateUsers` |
| Read your home | It is empty. Only the build folder is there. | `TemporaryFileSystem`, `BindPaths` |
| Reach the session bus or the compositor | Their sockets are not there, and the build cannot open unix sockets. | `TemporaryFileSystem`, `RestrictAddressFamilies` |
| Go around the rule for sockets | 32-bit system calls and `io_uring` are off, because the rule does not cover them. | `SystemCallArchitectures`, `SystemCallFilter` |
| See or stop your programs | It sees only its own processes, and the files that control the others are read only. | `PrivatePIDs`, `ProtectControlGroups` |
| Read what you type in a terminal | The terminals of the PC are not there. The shared memory and the keyring of the kernel are empty. | `InaccessiblePaths`, `KeyringMode` |
| Change the system | `/usr` and `/etc` are read only. | `BindReadOnlyPaths` |
| Use the network | Allowed for the whole build. |  |
| Go on in the background | systemd ends all its processes together with the run. | `BindsTo` |

The network stays on, because many Go, Node and Rust packages download parts while they build. If systemd refuses one of these settings, the build fails. It never runs with fewer.

A package may name a key that signs its source. The run copies this public key from your GnuPG into the build folder. If you do not have it, the panel names the key and the package waits. deskshell does not fetch keys, because you decide which key you trust.

## The install

The build run reads each finished package before it offers it. [`check_built`]

| Checked | Must be |
| --- | --- |
| Name | A name that the approval covers, once each. Other packages from the same build are left out. |
| Version | The approved one. A `-git` package can have another one. No package may be older than the installed one. |
| Install script | The approved file, byte for byte. |
| Dependencies | All installed, or part of the same result. Otherwise pacman would install more than what is named at the PIN field. |

The result lists each package file with its SHA-256. The second PIN is for this list. Before pacman starts, the run checks the list, the files and the approvals again. It also asks pacman, without root, what it would install. If that is not exactly the list, nothing is installed. This comes once before the PIN and once after it. [`planned`] If the installed packages changed since the build, the result is dropped and the packages are built again. [`check_ready`] [`stamp`]

## What stays by hand

deskshell never opens a terminal for an AUR package. For these cases the panel says why and links to the page of the package:

| Case | Why |
| --- | --- |
| A new package | The review is only for packages that are installed. |
| It needs another package that only the AUR has | That one was not reviewed. If it is an update in the same list, the panel says which one comes first. |
| Several official packages fit a need | You choose one and install it. |
| A binary file or a link among its AUR files | A person cannot read it here. |
| It runs 32-bit programs or needs a terminal while it builds | The closed build has neither. |
| pacman has a question, for example about a conflict | The run answers no questions. The built files stay, and the toast names their folder. |

## What a review does not cover

- You review the build script and not the program. If the project behind it is attacked, the diff can be only a new version and a new checksum.
- An approved package becomes part of the system. Its install script runs as root, and its files go to `/usr`. The closed build protects your files and your login only while it builds.
- The build has the network, so it can reach the internet and your home network. It has none of your files to send.

## When something fails

| What fails | What happens | What the user sees |
| --- | --- | --- |
| The AUR does not answer | Nothing changes. Approved packages can still be built. | The reason and a button to try again |
| The archive is older than the version on the AUR | The AUR keeps old archives for some minutes. The next check tries again. | “The AUR has not published the files yet” |
| The first run fails or is cancelled | No build starts. The packages stay approved. | As for each update |
| One build fails | The others go on. The failed one is not built again by itself. | “Build failed”, with “Open log” and “Build again” |
| A build takes more than 3 hours | It is stopped and counts as failed. | The same |
| You press Stop during a build | The closed unit is stopped. The packages stay approved. | The button to build them |
| You close the panel during a run | The run goes on. | The progress in the bar, and a toast at the end |
| The run dies during a build | systemd ends the closed unit with it. The packages stay approved. | A toast that the build stopped |
| The shell restarts | The run goes on. The new shell shows it and takes the next step once. | The progress again |
| pacman would install more than the list | Nothing is installed, and no PIN is asked. The built files stay. | The names of the other packages |
| pacman refuses the packages | Nothing is installed. The built files stay. | The last error line and “Open log” |

[`act`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/aur_review/mod.rs#L620 "fn act(&mut self, token"
[`CHILD_SCRIPT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/install/runner.rs#L51 "pub const CHILD_SCRIPT"
[`after`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/aur/step.rs#L258 "pub fn after("
[`run`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/install/build.rs#L85 "pub async fn run("
[`Watch`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/aur/step.rs#L248 "pub enum Watch"
[`built`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/aur/toast.rs#L99 "pub fn built("
[`AUR_INSTALL_SCRIPT`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/install/runner.rs#L69 "pub const AUR_INSTALL_SCRIPT"
[`Kind`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/install/launch.rs#L6 "pub enum Kind"
[`load`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/load.rs#L160 "pub fn load("
[`unpack`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/files.rs#L58 "pub fn unpack("
[`digest`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/files.rs#L167 "pub fn digest("
[`approve`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/store.rs#L174 "pub fn approve("
[`run_view`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/aur_review/view.rs#L648 "fn run_view<'a>("
[`Way`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/aur/step.rs#L63 "pub struct Way"
[`auth_takes_escape`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/auth_link.rs#L381 "pub(super) fn auth_takes_escape("
[`auth_host_closed`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/shell/auth_link.rs#L386 "pub(super) fn auth_host_closed("
[`labels`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/labels.rs#L65 "pub fn labels("
[`parts`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/text.rs#L33 "pub fn parts("
[`changes`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/diff.rs#L100 "pub fn changes("
[`Note`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/diff.rs#L54 "pub enum Note"
[`wrap`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/aur_review/document.rs#L190 "fn wrap("
[`READING`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/aur_review/gate.rs#L19 "pub const READING"
[`may_act`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/deskshell/src/panel/aur_review/mod.rs#L646 "fn may_act("
[`stand`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/waiting.rs#L142 "fn stand(&self"
[`from_vcs`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/waiting.rs#L48 "pub fn from_vcs("
[`build`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/install/closed.rs#L91 "pub async fn build("
[`closed_properties`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/systemd.rs#L230 "fn closed_properties"
[`check_built`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/built.rs#L38 "pub fn check_built("
[`planned`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/install/aur.rs#L294 "pub async fn planned("
[`check_ready`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/system/src/install/aur.rs#L269 "pub async fn check_ready("
[`stamp`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/store.rs#L79 "pub fn stamp("
[`went_back`]: https://github.com/kengzzzz/deskshell/blob/v0.9.3/crates/pacman/src/review/waiting.rs#L106 "fn went_back("
