# deskshell

A desktop shell for Hyprland, written in Rust with [iced](https://github.com/iced-rs/iced). It draws the bar, the launcher and the panels, shows notifications, answers password and security key prompts, and locks the screen.

![deskshell demo](assets/readme-demo.gif)

It is one person's daily desktop, built around one machine with Arch Linux, Hyprland and a YubiKey. It is shared as it is, not as something to install.

## What's in it

- **Bar**: workspaces, window tabs, the tray, what is playing with a live spectrum, the clock, status icons, and dots when a mic or camera is in use.
- **Launcher**: apps, a calculator, web search with DuckDuckGo bangs, and quick actions like screenshots, the color picker and keep awake.
- **Hub**: notifications, Wi-Fi, Bluetooth, volume, brightness, night light, power profiles and system stats.
- **Panels**: a calendar with holidays, media controls, clipboard history with image and link previews, an overview of every window, a power menu and a screen share picker.
- **Updates**: checks for package updates and installs them from the Hub, asking for a PIN. AUR updates open a panel that shows each change first. Approved ones are built in a closed systemd unit and need a second PIN.
- **Lock screen and greeter**: unlock with a PIN and a YubiKey touch.
- **Prompts**: a polkit agent, the keyring prompt, and touch prompts for GPG, SSH and sudo.
- **Second user**: runs apps such as games as another user in the same session.

Every color and size lives in one theme file that reloads on save. Thai text and keyboard layouts work everywhere.

## How it's built

- The lock screen is its own process, so a shell crash never unlocks the screen.
- Each unlock attempt runs PAM in its own small process, so a pending key touch can always be cancelled.
- The shell talks to the system over protocols (D-Bus, Wayland, PulseAudio, Hyprland IPC) instead of C libraries. The release binaries link only glibc, the unwinder and, for `deskshell-pam`, libpam.
- No telemetry. The only network calls fetch the calendar's holidays, DuckDuckGo's bang list, the package databases and, when game presence is on, Discord's game list.

<details>
<summary>What each binary does</summary>

| Binary | Does |
|---|---|
| `deskshell` | The bar, the panels, toasts, the polkit agent and the keyring prompt. It also starts the session (`deskshell session`). |
| `deskshell-lock` | The session lock. It runs on its own, so a shell crash never unlocks or blocks it. |
| `deskshell-pam` | A small PAM worker, one per unlock attempt, so a pending touch can always be cancelled. |
| `deskshell-greeter` | A greetd greeter. |
| `deskshell-gpg` | A proxy on gpg-agent's socket that tells the shell when GPG waits for a key touch. |
| `deskshell-bridge` | One-way bridges to a second user who runs apps (such as games) in the same Wayland session: a filtered Wayland socket, app launches, desktop shortcuts, notifications and tray. |

</details>

## How each part works

`design/` has one page per part: what runs where, what is checked in which order, and what happens when something fails. Clone the repo and open `design/index.html` in a browser.

To check a page against the code:

1. Follow its code links. Each one opens the function behind the claim, at the release the page describes.
2. Run `design/links.py`. It lists the pages whose code changed since that release. Read those again.
3. When a page is right again, run `design/links.py TAG design/PAGE.html` to point its links at the new release. It stops if a linked function is gone.

## License

MIT or Apache-2.0, at your option. The bundled IBM Plex and Material Symbols fonts keep their own licenses (`crates/ui/assets/fonts`). `vendor/iced_wgpu` is a patched copy of iced_wgpu under MIT (see `vendor/README.md`). The wallpaper in the demo is [Panorama Milky way in Štikada lake](https://www.flickr.com/photos/183939796@N07/49304490832/) by Šime Barešić, released under CC0.
