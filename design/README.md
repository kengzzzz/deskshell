# deskshell design

How each part of deskshell works, one page per part. The pages describe the design. They show what runs where, in which order things happen, what is checked, and what happens when something fails. Every claim that matters links to the code.

## The processes

![Hyprland on the left. deskshell-wallpaper draws on it, deskshell-idle turns the screen off, deskshell-lock locks it, and deskshell draws the bar and panels and gets key binds and events. The shell and the idle process start the lock. The lock starts one deskshell-pam per attempt. The shell talks to system services, gets touch waits from deskshell-gpg, and notifications and a tray item from deskshell-bridge.](img/processes.svg)

Each box named deskshell is its own process, so one can crash or restart without the others. The lock never depends on the shell.

| Process | Started by | When it stops |
| --- | --- | --- |
| `deskshell` | The graphical session | systemd starts it again after 1 s. Apps it started, and the lock, keep running. |
| `deskshell-lock` | The shell, the idle process, or the session start | After a crash systemd starts it again, and the screen stays locked meanwhile. |
| `deskshell-pam` | The lock, once for each unlock attempt | The attempt fails. |
| `deskshell-idle` | The graphical session | systemd starts it again after 1 s. |
| `deskshell-wallpaper` | The graphical session | After a crash systemd starts it again. |
| `deskshell-gpg` | The user's systemd, also without a desktop | systemd starts it again, and gpg-agent gets its own sockets back in between. |
| `deskshell-bridge` | Units that the user sets up, one for each bridge | Only that bridge is gone. |
| `deskshell-greeter` | greetd, before login | greetd starts it again. |

## From login to desktop

| Login | Session | Desktop |
| --- | --- | --- |
| greetd runs the greeter in its own Hyprland. The greeter passes the PIN and the messages between the person and greetd, which runs PAM. | greetd runs `deskshell session`. It sets the environment and starts Hyprland as a systemd unit, then the graphical session. | systemd starts the shell, the idle process and the wallpaper beside each other. |
| See [Greeter](greeter.md) and [PIN and key check](unlock.md). | See [Session start](session.md). | See [Shell loop and panels](shell.md). |

## All pages

### Session and lock

| Page | What it covers |
| --- | --- |
| [Session start](session.md) | Starts Hyprland and the desktop, and cleans up at logout |
| [Greeter](greeter.md) | The login screen before any session |
| [Lock screen](lock.md) | Locks the session, draws the lock screen and unlocks it |
| [PIN and key check](unlock.md) | How a PIN and a security key are checked |
| [Idle](idle.md) | Lock, screen off and sleep when nobody uses the PC |
| [Wallpaper](wallpaper.md) | The desktop picture |
| [Hyprland connection](hyprland.md) | The copy of Hyprland's windows and workspaces, and the commands to it |
| [Commands and IPC](ipc.md) | Key binds and scripts that control the shell |

### Shell and panels

| Page | What it covers |
| --- | --- |
| [Shell loop and panels](shell.md) | The one loop that holds the state, and the rules for panels |
| [Bar](bar.md) | The bar on each monitor |
| [Tray](tray.md) | App icons in the bar and their menus |
| [Launcher](launcher.md) | Finds apps, calculates and runs commands |
| [Overview](overview.md) | All workspaces with live windows |
| [Clipboard](clipboard.md) | The history of what was copied |
| [Calendar](calendar.md) | The month and the public holidays |
| [Hub](hub.md) | Notifications, quick controls and connections in one place |
| [Keyboard layout](keyboard-layout.md) | One keyboard layout for each window |
| [Live thumbnails](thumbnails.md) | Live pictures of windows and screens |
| [Theme and widgets](toolkit.md) | Colors, fonts, motion and the shared widgets |

### Prompts

| Page | What it covers |
| --- | --- |
| [Admin prompts](polkit.md) | Asks for the PIN when a program needs admin rights |
| [Keyring prompt](keyring.md) | Asks for the keyring password and for GnuPG |
| [Key touch prompts](touch.md) | Shows that a security key waits for a touch |

### Notifications and capture

| Page | What it covers |
| --- | --- |
| [Notifications](notifications.md) | Toasts, history and do not disturb |
| [Sounds](sounds.md) | The two events that make a sound |
| [Screenshots](screenshot.md) | Area and full screenshots |
| [Color picker](color-picker.md) | The color of one pixel |
| [Screen recording](recording.md) | Records a window |
| [Screen share picker](share-picker.md) | Chooses what an app may see of the screen |

### System

| Page | What it covers |
| --- | --- |
| [Media and volume](media.md) | Players, volume and the spectrum |
| [Mic and camera dots](in-use.md) | Shows who uses the microphone or the camera |
| [Network and Bluetooth](network.md) | Wi-Fi, cable and Bluetooth |
| [Displays](displays.md) | Brightness, night light, VRR and HDR |
| [Power profiles and CPU](power.md) | CPU modes, the game boost and core isolation |
| [System stats](stats.md) | Load, temperatures and device batteries |
| [UPS](ups.md) | Power outages and the power off |
| [Package updates](updates.md) | Finds and installs package updates |
| [AUR review](aur-review.md) | Shows what changed in an AUR package, then builds and installs it |

### Second user

| Page | What it covers |
| --- | --- |
| [Second user bridge](bridge.md) | Windows, notifications and games of a second user |
| [Game presence](presence.md) | Shows the second user's game in Discord |
