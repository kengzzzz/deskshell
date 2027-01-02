# deskshell

A desktop shell for Hyprland, written in Rust with [iced](https://github.com/iced-rs/iced). It draws the bar, the launcher and the panels, shows notifications, answers password and security key prompts, and locks the screen.

![deskshell demo](assets/readme-demo.gif)

It is one person's daily desktop, built around one machine with Arch Linux, Hyprland and a YubiKey. It is shared as it is, not as something to install.

## What's in it

- **Bar**: workspaces, window tabs, the tray, what is playing with a live spectrum, the clock, status icons, and dots when a mic or camera is in use.
- **Launcher**: apps, a calculator, web search with DuckDuckGo bangs, and quick actions like screenshots, the color picker and keep awake.
- **Hub**: notifications, Wi-Fi, Bluetooth, volume, brightness, night light, power profiles and system stats.
- **Panels**: a calendar with holidays, media controls, clipboard history with image and link previews, an overview of every window, a power menu and a screen share picker.
- **Updates**: checks for package updates and installs them from one panel, asking for a PIN. For AUR packages it shows each change first. Approved ones are built in a closed systemd unit and need a second PIN.
- **Lock screen and greeter**: unlock with a PIN and a YubiKey touch.
- **Prompts**: a polkit agent, the keyring prompt, and touch prompts for GPG, SSH and sudo.
- **Second user**: runs apps such as games as another user in the same session.

Every color and size lives in one theme file that reloads on save. Thai text and keyboard layouts work everywhere.

## How it's built

- The lock screen is its own process, so a shell crash never unlocks the screen.
- Each unlock attempt runs PAM in its own small process, so a pending key touch can always be cancelled.
- The shell talks to the system over protocols (D-Bus, Wayland, PulseAudio, Hyprland IPC) instead of C libraries. The release binaries link only glibc, the unwinder and, for `deskshell-pam`, libpam.
- No telemetry. The only network calls fetch the calendar's holidays, DuckDuckGo's bang list, the package databases, the files of AUR packages and their sources, and cover art when a player gives a web address for it. When game presence is on, they also fetch Discord's game list.

<details>
<summary>What each binary does</summary>

| Binary | Does |
|---|---|
| `deskshell` | The bar, the panels, toasts, the polkit agent and the keyring prompt. It also starts the session (`deskshell session`). |
| `deskshell-lock` | The session lock. It runs on its own, so a shell crash never unlocks or blocks it. |
| `deskshell-pam` | A small PAM worker, one per unlock attempt, so a pending touch can always be cancelled. |
| `deskshell-idle` | Locks the session, turns the screen off and suspends after a time without input. |
| `deskshell-wallpaper` | Draws the desktop picture. |
| `deskshell-greeter` | A greetd greeter. |
| `deskshell-gpg` | A proxy on gpg-agent's socket that tells the shell when GPG waits for a key touch. |
| `deskshell-bridge` | Connects a second user who runs apps, such as games, in the same Wayland session. It carries their windows, app launches, desktop shortcuts, notifications, a tray item, and the game that Discord shows. |

</details>

## Setup that the package leaves to you

- Hyprland needs `misc:allow_session_lock_restore`, or a lock that crashed cannot come back. See [Lock screen](design/lock.md#every-way-out).
- Your user must be in the group `deskshell-power` to change the CPU mode. See [Power profiles and CPU](design/power.md#why-no-root-is-needed).
- A UPS is watched only with an `ups.toml`. See [UPS](design/ups.md#the-poll).
- The battery of a Keychron mouse or keyboard needs a udev rule for its device node. See [System stats](design/stats.md#from-keychron-devices).

## How each part works

[`design/`](design/README.md) has one page per part. Each page shows what runs where, what is checked in which order, and what happens when something fails.

To check a page against the code:

1. Follow its code links. Each one opens the function behind the claim, at the release the page describes.
2. Run `design/links.py`. It fails when code that a page links to changed since the page was checked, when a code file belongs to no page, and when a link line cannot be read or a linked page or picture is missing. It also lists files with other changes. Read those pages again.
3. When a page is right again, run `design/links.py TAG design/PAGE.md` to point its links at the new release. It stops if a linked function is gone.

The release workflow runs `design/links.py --release` before it builds, so a release cannot come with links to changed code. The script does not read the text. A claim without a code link needs a person to check it.

## License

MIT or Apache-2.0, at your option. The bundled IBM Plex and Material Symbols fonts keep their own licenses (`crates/ui/assets/fonts`). `vendor/iced_wgpu` is a patched copy of iced_wgpu under MIT (see `vendor/README.md`). The wallpaper in the demo is [Panorama Milky way in Štikada lake](https://www.flickr.com/photos/183939796@N07/49304490832/) by Šime Barešić, released under CC0.
